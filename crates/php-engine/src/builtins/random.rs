//! ext/random: the `Random\*` namespace, its engines, and the `mt_rand` family.
//!
//! Engine generation is delegated to proven implementations (`rand_pcg`,
//! `rand_xoshiro`, the OS CSPRNG); the Mt19937 state machine follows
//! ext/random/engine_mt19937.c because PHP additionally exposes the legacy
//! MT_RAND_PHP variant and the raw 624-word state, neither of which a
//! general-purpose crate models. Its output is cross-checked against
//! `rand_mt` in the tests below.

use crate::args::Arguments as CallArgs;
use std::cell::RefCell;
use std::rc::Rc;

use rand_pcg::Lcg128Xsl64;
use rand_pcg::rand_core::{Rng, SeedableRng};
use rand_xoshiro::Xoshiro256StarStar;

use super::{BuiltinClass, arg, has_arg, this_obj};
use crate::array::{ArraySnapshot, Key, ZArray};
use crate::class::ClassEntry;
use crate::func::FuncRef;
use crate::object::{Extra, SLOT_RO_INIT, SLOT_UNSET, ZObj};
use crate::vm::Vm;
use crate::vm::ops::{to_double, to_long};
use crate::zval::{ZStr, Zval};

const N: usize = 624;
const M: usize = 397;
/// `PHP_RANDOM_RANGE_ATTEMPTS`
const RANGE_ATTEMPTS: u32 = 50;
/// `PHP_MT_RAND_MAX`
const MT_RAND_MAX: i64 = 0x7fff_ffff;
/// `php_random_uint128_constant(2549297995355413924, 4865540595714422341)`
const PCG_MULT: u128 = 0x2360_ED05_1FC6_5DA4_4385_DF64_9FCC_F645;
/// `php_random_uint128_constant(6364136223846793005, 1442695040888963407)`
const PCG_INC: u128 = (6364136223846793005u128 << 64) | 1442695040888963407u128;

// ---------------------------------------------------------------- CSPRNG

/// OS randomness (`php_random_bytes`); ext/session seeds its ids with it too.
pub fn cspng(buf: &mut [u8]) {
    if getrandom::fill(buf).is_ok() {
        return;
    }
    // xorshift over a time/pid seed: only reached if the OS refused
    let t = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(1)
        ^ ((crate::platform::process_id() as u64) << 32);
    let mut h = t | 1;
    for b in buf.iter_mut() {
        h ^= h << 13;
        h ^= h >> 7;
        h ^= h << 17;
        *b = h as u8;
    }
}

fn random_u32() -> u32 {
    let mut b = [0u8; 4];
    cspng(&mut b);
    u32::from_le_bytes(b)
}

fn random_u64() -> u64 {
    let mut b = [0u8; 8];
    cspng(&mut b);
    u64::from_le_bytes(b)
}

fn random_u128() -> u128 {
    let mut b = [0u8; 16];
    cspng(&mut b);
    u128::from_le_bytes(b)
}

// ---------------------------------------------------------------- Mt19937

/// `php_random_status_state_mt19937`.
#[derive(Clone)]
pub struct RandState {
    state: [u32; N],
    count: usize,
    seeded: bool,
    /// MT_RAND_PHP legacy mode
    pub php_mode: bool,
}

impl Default for RandState {
    fn default() -> Self {
        RandState {
            state: [0; N],
            count: N,
            seeded: false,
            php_mode: false,
        }
    }
}

/// `twist` / `twist_php` (they differ only in which word's low bit is used).
#[inline]
fn twist(m: u32, u: u32, v: u32, php: bool) -> u32 {
    let mix = (u & 0x8000_0000) | (v & 0x7fff_ffff);
    let lo = if php { u & 1 } else { v & 1 };
    m ^ (mix >> 1) ^ ((lo as i32).wrapping_neg() as u32 & 0x9908_b0df)
}

impl RandState {
    pub fn seed(&mut self, seed: u32) {
        self.state[0] = seed;
        for i in 1..N {
            let p = self.state[i - 1];
            self.state[i] = 1812433253u32
                .wrapping_mul(p ^ (p >> 30))
                .wrapping_add(i as u32);
        }
        self.reload();
        self.seeded = true;
    }

    fn reload(&mut self) {
        let s = &mut self.state;
        let php = self.php_mode;
        for i in 0..N - M {
            s[i] = twist(s[i + M], s[i], s[i + 1], php);
        }
        for i in N - M..N - 1 {
            s[i] = twist(s[i + M - N], s[i], s[i + 1], php);
        }
        s[N - 1] = twist(s[M - 1], s[N - 1], s[0], php);
        self.count = 0;
    }

    fn ensure_seeded(&mut self) {
        if !self.seeded {
            // php_random_default_status(): seed fresh, in MT_RAND_MT19937 mode
            self.php_mode = false;
            self.seed(random_u32());
        }
    }

    pub fn next_u32(&mut self) -> u32 {
        self.ensure_seeded();
        if self.count >= N {
            self.reload();
        }
        let mut s1 = self.state[self.count];
        self.count += 1;
        s1 ^= s1 >> 11;
        s1 ^= (s1 << 7) & 0x9d2c_5680;
        s1 ^= (s1 << 15) & 0xefc6_0000;
        s1 ^ (s1 >> 18)
    }

    /// `php_mt_rand_common`: rand() allows min > max, mt_rand does not.
    pub fn common(&mut self, min: i64, max: i64) -> i64 {
        if !self.php_mode {
            return self.next_range(min, max);
        }
        let r = (self.next_u32() >> 1) as f64;
        let offset = ((max as f64 - min as f64 + 1.0) * (r / (MT_RAND_MAX as f64 + 1.0))) as u64;
        (offset as i64).wrapping_add(min)
    }

    /// `php_mt_rand_range` (`php_random_range` over the mt19937 algorithm).
    ///
    /// The 50-attempt bail-out cannot fire for a uniform engine; the modulo
    /// result is kept as the fallback (php_random_range64 throws there).
    pub fn next_range(&mut self, min: i64, max: i64) -> i64 {
        let umax = (max as u64).wrapping_sub(min as u64);
        if umax > u32::MAX as u64 {
            let mut result = self.next_u32() as u64 | (self.next_u32() as u64) << 32;
            if umax != u64::MAX {
                let umax = umax + 1;
                if umax & (umax - 1) == 0 {
                    result &= umax - 1;
                } else {
                    let limit = u64::MAX - (u64::MAX % umax) - 1;
                    let mut count = 0;
                    while result > limit {
                        count += 1;
                        if count > RANGE_ATTEMPTS {
                            break;
                        }
                        result = self.next_u32() as u64 | (self.next_u32() as u64) << 32;
                    }
                    result %= umax;
                }
            }
            return result.wrapping_add(min as u64) as i64;
        }
        let mut result = self.next_u32();
        if umax != u32::MAX as u64 {
            let umax = umax as u32 + 1;
            if umax & (umax - 1) == 0 {
                result &= umax - 1;
            } else {
                let limit = u32::MAX - (u32::MAX % umax) - 1;
                let mut count = 0;
                while result > limit {
                    count += 1;
                    if count > RANGE_ATTEMPTS {
                        break;
                    }
                    result = self.next_u32();
                }
                result %= umax;
            }
        }
        (result as u64).wrapping_add(min as u64) as i64
    }

    /// `mt19937_serialize`: 624 LE-hex words, then count and mode.
    fn serialize(&self) -> ZArray {
        let mut out = ZArray::with_capacity(N + 2);
        for v in self.state {
            out.push(hex_zval(&v.to_le_bytes()));
        }
        out.push(Zval::Long(self.count as i64));
        out.push(Zval::Long(self.php_mode as i64));
        out
    }

    /// `mt19937_unserialize`.
    fn unserialize(&mut self, data: &ZArray) -> bool {
        if data.len() != N + 2 {
            return false;
        }
        for (i, entry) in self.state.iter_mut().enumerate() {
            let s_entry = data.get_int(i as i64);
            let Some(Zval::Str(s)) = s_entry.as_deref() else {
                return false;
            };
            if s.len() != 8 {
                return false;
            }
            let Some(raw) = unhex(s.as_bytes()) else {
                return false;
            };
            *entry = u32::from_le_bytes(raw.try_into().unwrap());
        }
        match data.get_int(N as i64).as_deref() {
            Some(Zval::Long(c)) if (0..=N as i64).contains(c) => self.count = *c as usize,
            _ => return false,
        }
        match data.get_int(N as i64 + 1).as_deref() {
            Some(Zval::Long(0)) => self.php_mode = false,
            Some(Zval::Long(1)) => self.php_mode = true,
            _ => return false,
        }
        self.seeded = true;
        true
    }
}

// ---------------------------------------------------------------- engines

/// `php_random_pcgoneseq128xslrr64_seed128`.
fn pcg_seed128(seed: u128) -> Lcg128Xsl64 {
    let s = PCG_INC; // step() from the zero state
    let s = s.wrapping_add(seed);
    let s = s.wrapping_mul(PCG_MULT).wrapping_add(PCG_INC);
    Lcg128Xsl64::from_state(s, PCG_INC >> 1)
}

/// `php_random_pcgoneseq128xslrr64_advance`.
fn pcg_advance(r: &mut Lcg128Xsl64, advance: u64) {
    let mut cur_mult = PCG_MULT;
    let mut cur_plus = PCG_INC;
    let mut acc_mult: u128 = 1;
    let mut acc_plus: u128 = 0;
    let mut n = advance;
    while n > 0 {
        if n & 1 != 0 {
            acc_mult = acc_mult.wrapping_mul(cur_mult);
            acc_plus = acc_plus.wrapping_mul(cur_mult).wrapping_add(cur_plus);
        }
        cur_plus = cur_mult.wrapping_add(1).wrapping_mul(cur_plus);
        cur_mult = cur_mult.wrapping_mul(cur_mult);
        n /= 2;
    }
    let st = acc_mult.wrapping_mul(r.state()).wrapping_add(acc_plus);
    *r = Lcg128Xsl64::from_state(st, PCG_INC >> 1);
}

/// Per-object engine state.
#[allow(
    clippy::large_enum_variant,
    reason = "Keep the native RNG state inline in its owning object"
)]
enum EngineState {
    Mt(RandState),
    Pcg(Lcg128Xsl64),
    Xo(Xoshiro256StarStar),
    Secure,
}

/// `php_random_result`
pub struct Gen {
    pub result: u64,
    pub size: usize,
}

impl EngineState {
    /// `algo->generate` for the native engines.
    fn generate(&mut self) -> Gen {
        match self {
            EngineState::Mt(s) => Gen {
                result: s.next_u32() as u64,
                size: 4,
            },
            EngineState::Pcg(r) => Gen {
                result: r.next_u64(),
                size: 8,
            },
            EngineState::Xo(r) => Gen {
                result: r.next_u64(),
                size: 8,
            },
            EngineState::Secure => Gen {
                result: random_u64(),
                size: 8,
            },
        }
    }

    fn serialize(&self) -> ZArray {
        match self {
            EngineState::Mt(s) => s.serialize(),
            EngineState::Pcg(r) => {
                let st = r.state();
                let mut a = ZArray::with_capacity(2);
                a.push(hex_zval(&((st >> 64) as u64).to_le_bytes()));
                a.push(hex_zval(&(st as u64).to_le_bytes()));
                a
            }
            EngineState::Xo(r) => xo_serialize(r),
            EngineState::Secure => ZArray::new(),
        }
    }

    fn unserialize(&mut self, data: &ZArray) -> bool {
        match self {
            EngineState::Mt(s) => s.unserialize(data),
            EngineState::Pcg(r) => {
                if data.len() != 2 {
                    return false;
                }
                let mut w = [0u64; 2];
                for (i, slot) in w.iter_mut().enumerate() {
                    let s_entry = data.get_int(i as i64);
                    let Some(Zval::Str(s)) = s_entry.as_deref() else {
                        return false;
                    };
                    if s.len() != 16 {
                        return false;
                    }
                    let Some(raw) = unhex(s.as_bytes()) else {
                        return false;
                    };
                    *slot = u64::from_le_bytes(raw.try_into().unwrap());
                }
                *r = Lcg128Xsl64::from_state(((w[0] as u128) << 64) | w[1] as u128, PCG_INC >> 1);
                true
            }
            EngineState::Xo(r) => {
                if data.len() != 4 {
                    return false;
                }
                let mut raw = [0u8; 32];
                for i in 0..4 {
                    let s_entry = data.get_int(i as i64);
                    let Some(Zval::Str(s)) = s_entry.as_deref() else {
                        return false;
                    };
                    if s.len() != 16 {
                        return false;
                    }
                    let Some(w) = unhex(s.as_bytes()) else {
                        return false;
                    };
                    raw[i * 8..i * 8 + 8].copy_from_slice(&w);
                }
                if raw.iter().all(|&b| b == 0) {
                    return false;
                }
                *r = Xoshiro256StarStar::from_seed(raw);
                true
            }
            EngineState::Secure => false,
        }
    }
}

fn xo_serialize(r: &Xoshiro256StarStar) -> ZArray {
    let raw = r.state();
    let mut a = ZArray::with_capacity(4);
    for w in raw.chunks(8) {
        a.push(hex_zval(w));
    }
    a
}

fn with_engine<R>(o: &ZObj, f: impl FnOnce(&mut EngineState) -> R) -> Option<R> {
    o.native::<RefCell<EngineState>, R>(|c| f(&mut c.borrow_mut()))
}

fn engine_create(_vm: &mut Vm, ce: &Rc<ClassEntry>) -> Extra {
    let st = match ce.lcname.as_bytes() {
        b"random\\engine\\mt19937" => EngineState::Mt(RandState::default()),
        b"random\\engine\\pcgoneseq128xslrr64" => EngineState::Pcg(pcg_seed128(0)),
        b"random\\engine\\xoshiro256starstar" => {
            EngineState::Xo(Xoshiro256StarStar::seed_from_u64(0))
        }
        _ => EngineState::Secure,
    };
    Extra::Native(Box::new(RefCell::new(st)))
}

/// Engine objects clone their state (`php_random_engine_common_clone_object`).
pub fn clone_engine(o: &ZObj) -> Option<Extra> {
    with_engine(o, |st| {
        let copy = match st {
            EngineState::Mt(s) => EngineState::Mt(s.clone()),
            EngineState::Pcg(r) => EngineState::Pcg(r.clone()),
            EngineState::Xo(r) => EngineState::Xo(r.clone()),
            EngineState::Secure => EngineState::Secure,
        };
        Extra::Native(Box::new(RefCell::new(copy)))
    })
}

// ---------------------------------------------------------------- sources

/// A source of random bits: the global Mt19937 or an engine object.
pub trait Source {
    fn generate(&mut self, vm: &mut Vm) -> Option<Gen>;
}

/// `php_random_default_engine()`.
pub struct GlobalEngine;

impl Source for GlobalEngine {
    fn generate(&mut self, vm: &mut Vm) -> Option<Gen> {
        Some(Gen {
            result: vm.rand.next_u32() as u64,
            size: 4,
        })
    }
}

pub struct ObjEngine(pub ZObj);

impl Source for ObjEngine {
    /// `engine_user.c::generate` for userland engines, the native algorithm
    /// otherwise.
    fn generate(&mut self, vm: &mut Vm) -> Option<Gen> {
        if let Some(g) = with_engine(&self.0, |st| st.generate()) {
            return Some(g);
        }
        let ce = self.0.ce().clone();
        let Some(f) = ce.find_method(b"generate").cloned() else {
            return Some(Gen { result: 0, size: 8 });
        };
        let r = vm.call_method_func(self.0.clone(), f, Vec::new());
        if vm.exception.is_some() || vm.exiting || vm.bailout {
            return None;
        }
        // the Engine interface declares `generate(): string`, so the return is
        // a plain string here (engine_user.c dereferences it without a check)
        let Zval::Str(s) = r.map(|v| v.deref()).unwrap_or(Zval::Null) else {
            return None;
        };
        let size = s.len().min(8);
        if size == 0 {
            vm.throw_error(
                "Random\\BrokenRandomEngineError",
                "A random engine must return a non-empty string",
            );
            return None;
        }
        let mut result = 0u64;
        for (i, &b) in s.iter().take(size).enumerate() {
            result |= (b as u64) << (8 * i);
        }
        Some(Gen { result, size })
    }
}

fn gen_u32(vm: &mut Vm, e: &mut dyn Source) -> Option<u32> {
    let mut result = 0u32;
    let mut total = 0usize;
    while total < 4 {
        let g = e.generate(vm)?;
        result |= (g.result as u32) << (total * 8);
        total += g.size;
    }
    Some(result)
}

fn gen_u64(vm: &mut Vm, e: &mut dyn Source) -> Option<u64> {
    let mut result = 0u64;
    let mut total = 0usize;
    while total < 8 {
        let g = e.generate(vm)?;
        result |= g.result << (total * 8);
        total += g.size;
    }
    Some(result)
}

fn broken_engine(vm: &mut Vm) {
    vm.throw_error(
        "Random\\BrokenRandomEngineError",
        format!("Failed to generate an acceptable random number in {RANGE_ATTEMPTS} attempts"),
    );
}

/// `php_random_range32`
fn range32(vm: &mut Vm, e: &mut dyn Source, umax: u32) -> Option<u32> {
    let mut result = gen_u32(vm, e)?;
    if umax == u32::MAX {
        return Some(result);
    }
    let umax = umax + 1;
    if umax & (umax - 1) == 0 {
        return Some(result & (umax - 1));
    }
    let limit = u32::MAX - (u32::MAX % umax) - 1;
    let mut count = 0;
    while result > limit {
        count += 1;
        if count > RANGE_ATTEMPTS {
            broken_engine(vm);
            return None;
        }
        result = gen_u32(vm, e)?;
    }
    Some(result % umax)
}

/// `php_random_range64`
fn range64(vm: &mut Vm, e: &mut dyn Source, umax: u64) -> Option<u64> {
    let mut result = gen_u64(vm, e)?;
    if umax == u64::MAX {
        return Some(result);
    }
    let umax = umax + 1;
    if umax & (umax - 1) == 0 {
        return Some(result & (umax - 1));
    }
    let limit = u64::MAX - (u64::MAX % umax) - 1;
    let mut count = 0;
    while result > limit {
        count += 1;
        if count > RANGE_ATTEMPTS {
            broken_engine(vm);
            return None;
        }
        result = gen_u64(vm, e)?;
    }
    Some(result % umax)
}

/// `php_random_range`
fn php_range(vm: &mut Vm, e: &mut dyn Source, min: i64, max: i64) -> Option<i64> {
    let umax = (max as u64).wrapping_sub(min as u64);
    if umax > u32::MAX as u64 {
        return Some(range64(vm, e, umax)?.wrapping_add(min as u64) as i64);
    }
    Some((range32(vm, e, umax as u32)? as u64).wrapping_add(min as u64) as i64)
}

// ---------------------------------------------------------------- helpers

fn hex_zval(v: &[u8]) -> Zval {
    const H: &[u8; 16] = b"0123456789abcdef";
    let mut out = Vec::with_capacity(v.len() * 2);
    for &b in v {
        out.push(H[(b >> 4) as usize]);
        out.push(H[(b & 15) as usize]);
    }
    Zval::Str(ZStr::new(out))
}

/// `php_random_hex2bin_le`: exactly 2*len hex digits, either case.
fn unhex(s: &[u8]) -> Option<Vec<u8>> {
    if !s.len().is_multiple_of(2) {
        return None;
    }
    let mut out = Vec::with_capacity(s.len() / 2);
    for c in s.chunks(2) {
        let hi = (c[0] as char).to_digit(16)?;
        let lo = (c[1] as char).to_digit(16)?;
        out.push((hi * 16 + lo) as u8);
    }
    Some(out)
}

fn class_name(ce: &ClassEntry) -> String {
    ce.name.to_string_lossy()
}

// ---------------------------------------------------------------- engine methods

fn engine_seed_u32(args: &CallArgs) -> u32 {
    match args.first() {
        Some(v) if !v.is_null() && !v.is_undef() => to_long(&arg(args, 0)) as u32,
        _ => random_u32(),
    }
}

fn mt_construct(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let mode = if has_arg(args, 1) {
        to_long(&arg(args, 1))
    } else {
        0
    };
    if mode != 0 && mode != 1 {
        vm.arg_value_error(2, "must be either MT_RAND_MT19937 or MT_RAND_PHP");
        return Zval::Null;
    }
    if mode == 1 {
        vm.deprecated("The MT_RAND_PHP variant of Mt19937 is deprecated");
    }
    let seed = engine_seed_u32(args);
    with_engine(&o, |st| {
        if let EngineState::Mt(s) = st {
            s.php_mode = mode == 1;
            s.seed(seed);
        }
    });
    Zval::Null
}

fn engine_generate(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let Some(g) = with_engine(&o, |st| st.generate()) else {
        return Zval::Null;
    };
    let mut bytes = Vec::with_capacity(g.size);
    for i in 0..g.size {
        bytes.push((g.result >> (8 * i)) as u8);
    }
    Zval::Str(ZStr::new(bytes))
}

/// `object_properties_load` for a strict-properties class: assign declared
/// non-static slots (refusing to re-initialize a readonly one), reject
/// everything else with "Cannot create dynamic property".
fn load_props(vm: &mut Vm, o: &ZObj, data: &ZArray) -> bool {
    let ce = o.ce().clone();
    let entries: ArraySnapshot<(Key, Zval)> = data.map_entries_owned(|k, v| (k.clone(), v.clone()));
    for (k, v) in entries {
        let Key::Str(name) = &k else {
            vm.plain_error(format!(
                "Cannot create dynamic property {}::$",
                class_name(&ce)
            ));
            return false;
        };
        // payload names may be mangled; match the plain name case-insensitively
        let (_, plain) = crate::vm::objects::unmangle(name.as_bytes());
        let info = ce.props.get(&ZStr::from_slice(plain)).cloned();
        match info {
            Some(info) if !info.is_static() => {
                let slot = info.slot as usize;
                let initialized = !o.props.borrow()[slot].is_undef()
                    || o.slot_flags.borrow()[slot] & SLOT_RO_INIT != 0;
                if info.is_readonly() && initialized {
                    vm.plain_error(format!(
                        "Cannot modify readonly property {}::${}",
                        class_name(&ce),
                        info.name.to_string_lossy()
                    ));
                    return false;
                }
                o.props.borrow_mut()[slot] = v;
                if info.is_readonly() {
                    o.slot_flags.borrow_mut()[slot] |= SLOT_RO_INIT;
                }
                o.slot_flags.borrow_mut()[slot] &= !SLOT_UNSET;
            }
            _ => {
                vm.plain_error(format!(
                    "Cannot create dynamic property {}::${}",
                    class_name(&ce),
                    String::from_utf8_lossy(plain)
                ));
                return false;
            }
        }
    }
    true
}

fn invalid_serial(vm: &mut Vm, ce: &ClassEntry) {
    vm.throw_error(
        "Exception",
        format!("Invalid serialization data for {} object", class_name(ce)),
    );
}

fn engine_serialize(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let members = ZArray::from_entries(super::serialize::object_props(&o));
    let state = with_engine(&o, |st| st.serialize()).unwrap_or_default();
    let mut out = ZArray::with_capacity(2);
    out.push(Zval::arr(members));
    out.push(Zval::arr(state));
    Zval::arr(out)
}

fn engine_unserialize(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let ce = o.ce().clone();
    let Some(Zval::Arr(d)) = args.first().map(|v| v.deref()) else {
        return Zval::Null;
    };
    let (members_entry, state_entry) = (d.get_int(0), d.get_int(1));
    let (Some(Zval::Arr(members)), Some(Zval::Arr(state))) =
        (members_entry.as_deref(), state_entry.as_deref())
    else {
        invalid_serial(vm, &ce);
        return Zval::Null;
    };
    if d.len() != 2 {
        invalid_serial(vm, &ce);
        return Zval::Null;
    }
    let (members, state) = (members.clone(), state.clone());
    if !load_props(vm, &o, &members) || vm.exception.is_some() {
        invalid_serial(vm, &ce);
        return Zval::Null;
    }
    if !with_engine(&o, |st| st.unserialize(&state)).unwrap_or(false) {
        invalid_serial(vm, &ce);
    }
    Zval::Null
}

fn engine_debug_info(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let mut out = ZArray::from_entries(super::serialize::object_props(&o));
    let state = with_engine(&o, |st| st.serialize()).unwrap_or_default();
    out.set(Key::Str(ZStr::from("__states")), Zval::arr(state));
    Zval::arr(out)
}

fn pcg_construct(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let seed = match args.first().map(|v| v.deref()) {
        Some(Zval::Str(s)) => {
            if s.len() != 16 {
                vm.arg_value_error(1, "must be a 16 byte (128 bit) string");
                return Zval::Null;
            }
            let bytes = s.to_vec();
            let mut t = [0u64; 2];
            for (i, w) in t.iter_mut().enumerate() {
                for (j, &b) in bytes[i * 8..i * 8 + 8].iter().enumerate() {
                    *w += (b as u64) << (j * 8);
                }
            }
            ((t[0] as u128) << 64) | t[1] as u128
        }
        Some(Zval::Long(n)) => n as u64 as u128,
        Some(Zval::Null) | None => random_u128(),
        Some(_) => {
            vm.arg_type_error(1, "must be of type string|int|null");
            return Zval::Null;
        }
    };
    with_engine(&o, |st| {
        if let EngineState::Pcg(r) = st {
            *r = pcg_seed128(seed);
        }
    });
    Zval::Null
}

fn pcg_jump(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let advance = to_long(&arg(args, 0));
    if advance < 0 {
        vm.arg_value_error(1, "must be greater than or equal to 0");
        return Zval::Null;
    }
    with_engine(&o, |st| {
        if let EngineState::Pcg(r) = st {
            pcg_advance(r, advance as u64);
        }
    });
    Zval::Null
}

fn xo_construct(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let st = match args.first().map(|v| v.deref()) {
        Some(Zval::Str(s)) => {
            if s.len() != 32 {
                vm.arg_value_error(1, "must be a 32 byte (256 bit) string");
                return Zval::Null;
            }
            let raw: [u8; 32] = s.as_bytes().try_into().unwrap();
            if raw.iter().all(|&b| b == 0) {
                vm.arg_value_error(1, "must not consist entirely of NUL bytes");
                return Zval::Null;
            }
            Xoshiro256StarStar::from_seed(raw)
        }
        Some(Zval::Long(n)) => Xoshiro256StarStar::seed_from_u64(n as u64),
        Some(Zval::Null) | None => loop {
            let mut b = [0u8; 32];
            cspng(&mut b);
            if b.iter().any(|&x| x != 0) {
                break Xoshiro256StarStar::from_seed(b);
            }
        },
        Some(_) => {
            vm.arg_type_error(1, "must be of type string|int|null");
            return Zval::Null;
        }
    };
    with_engine(&o, |slot| {
        if let EngineState::Xo(r) = slot {
            *r = st;
        }
    });
    Zval::Null
}

fn xo_jump(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    with_engine(&o, |st| {
        if let EngineState::Xo(r) = st {
            r.jump();
        }
    });
    Zval::Null
}

fn xo_jump_long(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    with_engine(&o, |st| {
        if let EngineState::Xo(r) = st {
            r.long_jump();
        }
    });
    Zval::Null
}

// ---------------------------------------------------------------- Randomizer

fn randomizer_construct(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let ce = o.ce().clone();
    let engine = match args.first().map(|v| v.deref()) {
        Some(Zval::Obj(e)) => Zval::Obj(e),
        _ => {
            let Some(sce) = vm.find_class(b"Random\\Engine\\Secure") else {
                return Zval::Null;
            };
            Zval::Obj(vm.instantiate_raw(&sce))
        }
    };
    vm.write_property_scoped(&o, &ZStr::from("engine"), engine, Some(&ce), false);
    Zval::Null
}

fn engine_of(vm: &mut Vm) -> Option<ZObj> {
    let o = this_obj(vm)?;
    let ce = o.ce().clone();
    match vm.read_property(&o, &ZStr::from("engine"), Some(&ce), false) {
        Zval::Obj(e) => Some(e),
        _ => None,
    }
}

fn next_int(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(e) = engine_of(vm) else {
        return Zval::Null;
    };
    let Some(g) = ObjEngine(e).generate(vm) else {
        return Zval::Null;
    };
    if g.size > std::mem::size_of::<i64>() {
        vm.throw_error(
            "Random\\RandomException",
            "Generated value exceeds size of int",
        );
        return Zval::Null;
    }
    Zval::Long((g.result >> 1) as i64)
}

fn next_float(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(e) = engine_of(vm) else {
        return Zval::Null;
    };
    let Some(result) = gen_u64(vm, &mut ObjEngine(e)) else {
        return Zval::Null;
    };
    // 53 bits of precision, taken from the top because some engines have
    // weak low bits.
    let step = 1.0 / ((1u64 << 53) as f64);
    Zval::Double(step * ((result >> 11) as f64))
}

fn get_float(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let min = to_double(&arg(args, 0));
    let max = to_double(&arg(args, 1));
    let mut boundary: &[u8] = b"ClosedOpen";
    if let Zval::Obj(b) = arg(args, 2) {
        let name = super::enums::case_name(&b);
        boundary = match name.as_bytes() {
            b"ClosedClosed" => b"ClosedClosed",
            b"OpenClosed" => b"OpenClosed",
            b"OpenOpen" => b"OpenOpen",
            _ => b"ClosedOpen",
        };
    }
    if !min.is_finite() {
        vm.arg_value_error(1, "must be finite");
        return Zval::Null;
    }
    if !max.is_finite() {
        vm.arg_value_error(2, "must be finite");
        return Zval::Null;
    }
    let Some(e) = engine_of(vm) else {
        return Zval::Null;
    };
    let mut src = ObjEngine(e);
    let v = match boundary {
        b"ClosedClosed" => {
            if max < min {
                vm.arg_value_error(2, "must be greater than or equal to argument #1 ($min)");
                return Zval::Null;
            }
            gamma_closed_closed(vm, &mut src, min, max)
        }
        b"OpenClosed" => {
            if max <= min {
                vm.arg_value_error(2, "must be greater than argument #1 ($min)");
                return Zval::Null;
            }
            gamma_open_closed(vm, &mut src, min, max)
        }
        b"OpenOpen" => {
            if max <= min {
                vm.arg_value_error(2, "must be greater than argument #1 ($min)");
                return Zval::Null;
            }
            let v = gamma_open_open(vm, &mut src, min, max);
            if v.is_some_and(|x| x.is_nan()) {
                vm.value_error(
                    "The given interval is empty, there are no floats between argument #1 ($min) and argument #2 ($max)",
                );
                return Zval::Null;
            }
            v
        }
        _ => {
            if max <= min {
                vm.arg_value_error(2, "must be greater than argument #1 ($min)");
                return Zval::Null;
            }
            gamma_closed_open(vm, &mut src, min, max)
        }
    };
    match v {
        Some(x) if !x.is_nan() => Zval::Double(x),
        _ => Zval::Null,
    }
}

fn get_int(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let min = to_long(&arg(args, 0));
    let max = to_long(&arg(args, 1));
    if max < min {
        vm.arg_value_error(2, "must be greater than or equal to argument #1 ($min)");
        return Zval::Null;
    }
    let Some(e) = engine_of(vm) else {
        return Zval::Null;
    };
    let php_mode =
        with_engine(&e, |st| matches!(st, EngineState::Mt(s) if s.php_mode)).unwrap_or(false);
    let mut src = ObjEngine(e);
    if php_mode {
        let Some(g) = src.generate(vm) else {
            return Zval::Null;
        };
        let r = (g.result >> 1) as f64;
        let offset = ((max as f64 - min as f64 + 1.0) * (r / (MT_RAND_MAX as f64 + 1.0))) as u64;
        return Zval::Long((offset as i64).wrapping_add(min));
    }
    match php_range(vm, &mut src, min, max) {
        Some(v) => Zval::Long(v),
        None => Zval::Null,
    }
}

fn get_bytes(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let length = to_long(&arg(args, 0));
    if length < 1 {
        vm.arg_value_error(1, "must be greater than 0");
        return Zval::Null;
    }
    let Some(e) = engine_of(vm) else {
        return Zval::Null;
    };
    let mut src = ObjEngine(e);
    let length = length as usize;
    let mut out = Vec::with_capacity(length);
    let mut slow = false;
    while out.len() < length {
        let Some(g) = src.generate(vm) else {
            return Zval::Null;
        };
        // the fast path is abandoned for good once an engine yields != 8 bytes
        if !slow && g.size == 8 && out.len() + 8 <= length {
            out.extend_from_slice(&g.result.to_le_bytes());
            continue;
        }
        slow = true;
        let mut r = g.result;
        for _ in 0..g.size {
            out.push((r & 0xff) as u8);
            r >>= 8;
            if out.len() >= length {
                break;
            }
        }
    }
    Zval::Str(ZStr::new(out))
}

fn get_bytes_from_string(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let source = match arg(args, 0) {
        Zval::Str(s) => s.to_vec(),
        _ => Vec::new(),
    };
    let length = to_long(&arg(args, 1));
    if source.is_empty() {
        vm.arg_value_error(1, "must not be empty");
        return Zval::Null;
    }
    if length < 1 {
        vm.arg_value_error(2, "must be greater than 0");
        return Zval::Null;
    }
    let Some(e) = engine_of(vm) else {
        return Zval::Null;
    };
    let mut src = ObjEngine(e);
    let length = length as usize;
    let max_offset = source.len() - 1;
    let mut out = Vec::with_capacity(length);
    if max_offset > 0xff {
        while out.len() < length {
            let Some(off) = php_range(vm, &mut src, 0, max_offset as i64) else {
                return Zval::Null;
            };
            out.push(source[off as usize]);
        }
        return Zval::Str(ZStr::new(out));
    }
    let mut mask = max_offset as u64;
    mask |= mask >> 1;
    mask |= mask >> 2;
    mask |= mask >> 4;
    mask *= 0x0101_0101_0101_0101;
    let mut failures = 0u32;
    while out.len() < length {
        let Some(g) = src.generate(vm) else {
            return Zval::Null;
        };
        let mut offsets = g.result & mask;
        for _ in 0..g.size {
            let off = (offsets & 0xff) as usize;
            offsets >>= 8;
            if off > max_offset {
                failures += 1;
                if failures > RANGE_ATTEMPTS {
                    broken_engine(vm);
                    return Zval::Null;
                }
                continue;
            }
            failures = 0;
            out.push(source[off]);
            if out.len() >= length {
                break;
            }
        }
    }
    Zval::Str(ZStr::new(out))
}

/// `php_binary_string_shuffle`
pub fn shuffle_bytes_with(vm: &mut Vm, src: &mut dyn Source, v: &mut [u8]) -> bool {
    let mut n_left = v.len();
    while n_left > 1 {
        n_left -= 1;
        let Some(rnd) = php_range(vm, src, 0, n_left as i64) else {
            return false;
        };
        let rnd = rnd as usize;
        if rnd != n_left {
            v.swap(n_left, rnd);
        }
    }
    true
}

/// `php_array_data_shuffle`, over a value list in hash order.
pub fn shuffle_values(vm: &mut Vm, src: &mut dyn Source, vals: &mut [Zval]) -> bool {
    let mut n_left = vals.len();
    while n_left > 1 {
        n_left -= 1;
        let Some(rnd) = php_range(vm, src, 0, n_left as i64) else {
            return false;
        };
        let rnd = rnd as usize;
        if rnd != n_left {
            vals.swap(n_left, rnd);
        }
    }
    true
}

fn shuffle_array(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(Zval::Arr(a)) = args.first().map(|v| v.deref()) else {
        return Zval::Null;
    };
    let mut vals: ArraySnapshot<Zval> = a.map_entries_owned(|_, value| value.clone());
    let Some(e) = engine_of(vm) else {
        return Zval::Null;
    };
    if !shuffle_values(vm, &mut ObjEngine(e), &mut vals) {
        return Zval::Null;
    }
    Zval::arr(ZArray::from_owned_list(vals))
}

fn shuffle_bytes(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let mut v = match arg(args, 0) {
        Zval::Str(s) => s.to_vec(),
        _ => Vec::new(),
    };
    if v.len() < 2 {
        return Zval::Str(ZStr::new(v));
    }
    let Some(e) = engine_of(vm) else {
        return Zval::Null;
    };
    if !shuffle_bytes_with(vm, &mut ObjEngine(e), &mut v) {
        return Zval::Null;
    }
    Zval::Str(ZStr::new(v))
}

/// `php_array_pick_keys`: `None` means an exception was thrown.
pub fn pick_keys(vm: &mut Vm, src: &mut dyn Source, a: &ZArray, num_req: i64) -> Option<Zval> {
    let num_avail = a.len();
    if num_avail == 0 {
        vm.arg_value_error(1, "must not be empty");
        return None;
    }
    if num_req == 1 {
        if num_avail < a.used() - (a.used() >> 1) {
            // less than half the buckets are used: linear scan to the offset
            let randval = php_range(vm, src, 0, num_avail as i64 - 1)?;
            for (i, (k, _)) in a.iter().enumerate() {
                if i as i64 == randval {
                    return Some(k.to_zval());
                }
            }
        }
        if a.is_packed() {
            // packed tables have no holes: the index is the key
            loop {
                let randval = php_range(vm, src, 0, a.used() as i64 - 1)?;
                if a.entry_at(randval as usize).is_some() {
                    return Some(Zval::Long(randval));
                }
            }
        }
        loop {
            let randval = php_range(vm, src, 0, a.used() as i64 - 1)?;
            if let Some((k, _)) = a.entry_at(randval as usize) {
                return Some(k.to_zval());
            }
        }
    }
    if num_req <= 0 || num_req as usize > num_avail {
        vm.arg_value_error(
            2,
            "must be between 1 and the number of elements in argument #1 ($array)",
        );
        return None;
    }
    // a large request is served by picking the complement
    let negative = num_req as usize > num_avail >> 1;
    let want = if negative {
        num_avail - num_req as usize
    } else {
        num_req as usize
    };
    let mut chosen = vec![false; num_avail];
    let mut left = want;
    let mut failures = 0u32;
    while left > 0 {
        let randval = php_range(vm, src, 0, num_avail as i64 - 1)? as usize;
        if chosen[randval] {
            failures += 1;
            if failures > RANGE_ATTEMPTS {
                broken_engine(vm);
                return None;
            }
        } else {
            chosen[randval] = true;
            left -= 1;
            failures = 0;
        }
    }
    let mut out = Vec::with_capacity(want);
    for (i, (k, _)) in a.iter().enumerate() {
        if chosen[i] ^ negative {
            out.push(k.to_zval());
        }
    }
    Some(Zval::arr(ZArray::from_list(out)))
}

fn pick_array_keys(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(Zval::Arr(a)) = args.first().map(|v| v.deref()) else {
        return Zval::Null;
    };
    let num = to_long(&arg(args, 1));
    let Some(e) = engine_of(vm) else {
        return Zval::Null;
    };
    match pick_keys(vm, &mut ObjEngine(e), &a, num) {
        Some(Zval::Arr(r)) => Zval::arr((*r).clone()),
        Some(v) => Zval::arr(ZArray::from_list(vec![v])),
        None => Zval::Null,
    }
}

fn randomizer_serialize(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let mut out = ZArray::with_capacity(1);
    out.push(Zval::arr(ZArray::from_entries(
        super::serialize::object_props(&o),
    )));
    Zval::arr(out)
}

fn randomizer_unserialize(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let ce = o.ce().clone();
    let fail = |vm: &mut Vm| {
        invalid_serial(vm, &ce);
        Zval::Null
    };
    let Some(Zval::Arr(d)) = args.first().map(|v| v.deref()) else {
        return fail(vm);
    };
    if d.len() != 1 {
        return fail(vm);
    }
    let members_entry = d.get_int(0);
    let Some(Zval::Arr(members)) = members_entry.as_deref() else {
        return fail(vm);
    };
    let members = members.clone();
    if !load_props(vm, &o, &members) || vm.exception.is_some() {
        return fail(vm);
    }
    let Some(engine_ce) = vm.find_class(b"Random\\Engine") else {
        return fail(vm);
    };
    match vm.read_property(&o, &ZStr::from("engine"), Some(&ce), true) {
        Zval::Obj(e) if e.ce().instance_of(&engine_ce) => Zval::Null,
        _ => fail(vm),
    }
}

// ---------------------------------------------------------------- γ-section

// "Drawing Random Floating-Point Numbers from an Interval" (Goualard, 2022)
fn gamma_low(x: f64) -> f64 {
    x - x.next_down()
}

fn gamma_high(x: f64) -> f64 {
    x.next_up() - x
}

fn gamma_max(x: f64, y: f64) -> f64 {
    if x.abs() > y.abs() {
        gamma_high(x)
    } else {
        gamma_low(y)
    }
}

fn split_int64(v: u64) -> (f64, f64) {
    ((v >> 2) as f64, (v & 3) as f64)
}

fn ceil_int(a: f64, b: f64, g: f64) -> u64 {
    let s = b / g - a / g;
    let e = if a.abs() <= b.abs() {
        -a / g - (s - b / g)
    } else {
        b / g - (s + a / g)
    };
    let si = s.ceil();
    if s != si {
        si as u64
    } else {
        si as u64 + u64::from(e > 0.0)
    }
}

fn gamma_closed_open(vm: &mut Vm, e: &mut dyn Source, min: f64, max: f64) -> Option<f64> {
    let g = gamma_max(min, max);
    let hi = ceil_int(min, max, g);
    if max <= min || hi < 1 {
        return Some(f64::NAN);
    }
    let k = 1 + range64(vm, e, hi - 1)?;
    if min.abs() <= max.abs() {
        if k == hi {
            Some(min)
        } else {
            let (k_hi, k_lo) = split_int64(k);
            Some(4.0 * (max * 0.25 - k_hi * g) - k_lo * g)
        }
    } else {
        let (k_hi, k_lo) = split_int64(k - 1);
        Some(4.0 * (min * 0.25 + k_hi * g) + k_lo * g)
    }
}

fn gamma_closed_closed(vm: &mut Vm, e: &mut dyn Source, min: f64, max: f64) -> Option<f64> {
    let g = gamma_max(min, max);
    let hi = ceil_int(min, max, g);
    if max < min {
        return Some(f64::NAN);
    }
    let k = range64(vm, e, hi)?;
    if min.abs() <= max.abs() {
        if k == hi {
            Some(min)
        } else {
            let (k_hi, k_lo) = split_int64(k);
            Some(4.0 * (max * 0.25 - k_hi * g) - k_lo * g)
        }
    } else if k == hi {
        Some(max)
    } else {
        let (k_hi, k_lo) = split_int64(k);
        Some(4.0 * (min * 0.25 + k_hi * g) + k_lo * g)
    }
}

fn gamma_open_closed(vm: &mut Vm, e: &mut dyn Source, min: f64, max: f64) -> Option<f64> {
    let g = gamma_max(min, max);
    let hi = ceil_int(min, max, g);
    if max <= min || hi < 1 {
        return Some(f64::NAN);
    }
    let k = range64(vm, e, hi - 1)?;
    if min.abs() <= max.abs() {
        let (k_hi, k_lo) = split_int64(k);
        Some(4.0 * (max * 0.25 - k_hi * g) - k_lo * g)
    } else if k == hi - 1 {
        Some(max)
    } else {
        let (k_hi, k_lo) = split_int64(k + 1);
        Some(4.0 * (min * 0.25 + k_hi * g) + k_lo * g)
    }
}

fn gamma_open_open(vm: &mut Vm, e: &mut dyn Source, min: f64, max: f64) -> Option<f64> {
    let g = gamma_max(min, max);
    let hi = ceil_int(min, max, g);
    if max <= min || hi < 2 {
        return Some(f64::NAN);
    }
    let k = 1 + range64(vm, e, hi - 2)?;
    if min.abs() <= max.abs() {
        let (k_hi, k_lo) = split_int64(k);
        Some(4.0 * (max * 0.25 - k_hi * g) - k_lo * g)
    } else {
        let (k_hi, k_lo) = split_int64(k);
        Some(4.0 * (min * 0.25 + k_hi * g) + k_lo * g)
    }
}

// ---------------------------------------------------------------- functions

fn mt_srand(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let mode = if has_arg(args, 1) {
        to_long(&arg(args, 1))
    } else {
        0
    };
    let php = mode == 1;
    vm.rand.php_mode = php;
    if php {
        vm.deprecated("The MT_RAND_PHP variant of Mt19937 is deprecated");
    }
    vm.rand.seed(engine_seed_u32(args));
    vm.ext.mt_seeded = true;
    Zval::Null
}

fn mt_rand(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    if args.is_empty() {
        // genrand_int31 in mt19937ar.c performs the right shift
        return Zval::Long((vm.rand.next_u32() >> 1) as i64);
    }
    let min = to_long(&arg(args, 0));
    let max = to_long(&arg(args, 1));
    if max < min {
        vm.arg_value_error(2, "must be greater than or equal to argument #1 ($min)");
        return Zval::Null;
    }
    Zval::Long(vm.rand.common(min, max))
}
fn rand(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    if args.is_empty() {
        return Zval::Long((vm.rand.next_u32() >> 1) as i64);
    }
    let min = to_long(&arg(args, 0));
    let max = to_long(&arg(args, 1));
    if max < min {
        return Zval::Long(vm.rand.common(max, min));
    }
    Zval::Long(vm.rand.common(min, max))
}

fn mt_getrandmax(_vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    Zval::Long(MT_RAND_MAX)
}

fn random_bytes(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let n = to_long(&arg(args, 0));
    if n < 1 {
        vm.arg_value_error(1, "must be greater than 0");
        return Zval::Null;
    }
    let mut v = vec![0u8; n as usize];
    cspng(&mut v);
    Zval::Str(ZStr::new(v))
}

/// `php_random_int` (csprng.c)
fn random_int(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let min = to_long(&arg(args, 0));
    let max = to_long(&arg(args, 1));
    if min > max {
        vm.arg_value_error(1, "must be less than or equal to argument #2 ($max)");
        return Zval::Null;
    }
    if min == max {
        return Zval::Long(min);
    }
    let umax = (max as u64).wrapping_sub(min as u64);
    let mut trial = random_u64();
    if umax != u64::MAX {
        let umax = umax + 1;
        if umax & (umax - 1) != 0 {
            let limit = u64::MAX - (u64::MAX % umax) - 1;
            while trial > limit {
                trial = random_u64();
            }
        }
        trial %= umax;
    }
    Zval::Long((min as u64).wrapping_add(trial) as i64)
}

/// `php_combined_lcg`
fn lcg_value(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    if !vm.ext.combined_lcg_seeded {
        let seed = random_u64();
        vm.ext.combined_lcg[0] = seed as u32 as i32;
        vm.ext.combined_lcg[1] = (seed >> 32) as u32 as i32;
        vm.ext.combined_lcg_seeded = true;
    }
    let st = &mut vm.ext.combined_lcg;
    st[0] = lcg_step(st[0], 53668, 40014, 12211, 2147483563);
    st[1] = lcg_step(st[1], 52774, 40692, 3791, 2147483399);
    let mut z = st[0] as i64 - st[1] as i64;
    if z < 1 {
        z += 2147483562;
    }
    Zval::Double(z as f64 * 4.656613e-10)
}

/// `PHP_COMBINED_LCG_MODMULT`
fn lcg_step(s: i32, a: i32, b: i32, c: i32, m: i64) -> i32 {
    let q = s / a;
    let mut v = (b as i64) * (s as i64 - (a as i64) * (q as i64)) - (c as i64) * (q as i64);
    if v < 0 {
        v += m;
    }
    v as i32
}

// ---------------------------------------------------------------- registration

pub static MT19937: BuiltinClass = BuiltinClass {
    name: "random\\engine\\mt19937",
    methods: &[
        ("__construct", mt_construct),
        ("generate", engine_generate),
        ("__serialize", engine_serialize),
        ("__unserialize", engine_unserialize),
        ("__debuginfo", engine_debug_info),
    ],
    create: Some(engine_create),
    no_new: false,
    no_clone: false,
    inherit_to_implementors: false,
    on_inherit: None,
    ctor_error: None,
};

pub static PCG: BuiltinClass = BuiltinClass {
    name: "random\\engine\\pcgoneseq128xslrr64",
    methods: &[
        ("__construct", pcg_construct),
        ("generate", engine_generate),
        ("jump", pcg_jump),
        ("__serialize", engine_serialize),
        ("__unserialize", engine_unserialize),
        ("__debuginfo", engine_debug_info),
    ],
    create: Some(engine_create),
    no_new: false,
    no_clone: false,
    inherit_to_implementors: false,
    on_inherit: None,
    ctor_error: None,
};

pub static XOSHIRO: BuiltinClass = BuiltinClass {
    name: "random\\engine\\xoshiro256starstar",
    methods: &[
        ("__construct", xo_construct),
        ("generate", engine_generate),
        ("jump", xo_jump),
        ("jumplong", xo_jump_long),
        ("__serialize", engine_serialize),
        ("__unserialize", engine_unserialize),
        ("__debuginfo", engine_debug_info),
    ],
    create: Some(engine_create),
    no_new: false,
    no_clone: false,
    inherit_to_implementors: false,
    on_inherit: None,
    ctor_error: None,
};

pub static SECURE: BuiltinClass = BuiltinClass {
    name: "random\\engine\\secure",
    methods: &[("generate", engine_generate)],
    create: Some(engine_create),
    no_new: false,
    no_clone: true,
    inherit_to_implementors: false,
    on_inherit: None,
    ctor_error: None,
};

pub static RANDOMIZER: BuiltinClass = BuiltinClass {
    name: "random\\randomizer",
    methods: &[
        ("__construct", randomizer_construct),
        ("nextint", next_int),
        ("nextfloat", next_float),
        ("getfloat", get_float),
        ("getint", get_int),
        ("getbytes", get_bytes),
        ("getbytesfromstring", get_bytes_from_string),
        ("shufflearray", shuffle_array),
        ("shufflebytes", shuffle_bytes),
        ("pickarraykeys", pick_array_keys),
        ("__serialize", randomizer_serialize),
        ("__unserialize", randomizer_unserialize),
    ],
    create: None,
    no_new: false,
    no_clone: true,
    inherit_to_implementors: false,
    on_inherit: None,
    ctor_error: None,
};

pub static FUNCS: &[crate::builtins::signatures::Function] = &[
    php_function!("random", lcg_value() -> float; flags: 2048, attrs: vec![crate::func::AttrDecl { name: crate::zval::ZStr::from_slice(b"Deprecated"), args: vec![(Some(crate::zval::ZStr::from_slice(b"since")), crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"8.4")))), (Some(crate::zval::ZStr::from_slice(b"message")), crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"use \x5cRandom\x5cRandomizer::getFloat() instead"))))], line: 1, strict_types: false, validation_error: None }], line_start: 2, line_end: 2),
    php_function!("random", mt_srand(
        php_param!(seed: (null|int) = php_default!(null)),
        php_param!(mode: int = php_constant_default!(MT_RAND_MT19937))
    ) -> void),
    php_function!("random", "srand" => mt_srand(
        php_param!(seed: (null|int) = php_default!(null)),
        php_param!(mode: int = php_constant_default!(MT_RAND_MT19937))
    ) -> void),
    php_function!("random", mt_rand(
        php_param!(min: int = php_constant_default!(UNKNOWN)),
        php_param!(max: int = php_constant_default!(UNKNOWN))
    ) -> int),
    php_function!("random", rand(
        php_param!(min: int = php_constant_default!(UNKNOWN)),
        php_param!(max: int = php_constant_default!(UNKNOWN))
    ) -> int),
    php_function!("random", mt_getrandmax() -> int),
    php_function!("random", "getrandmax" => mt_getrandmax() -> int),
    php_function!("random", random_bytes(php_param!(length: int)) -> string),
    php_function!("random", random_int(php_param!(min: int), php_param!(max: int)) -> int),
];

/// The `generate` method of a userland engine class, resolved the way
/// `randomizer_common_init` does (`function_table["generate"]`).
#[allow(dead_code)]
fn user_generate(o: &ZObj) -> Option<FuncRef> {
    o.ce().find_method(b"generate").cloned()
}

impl crate::object::NativeData for EngineState {
    fn trace(&self, visit: &mut dyn FnMut(&crate::zval::Zval)) {
        let _ = visit;
        match self {
            Self::Mt(_) | Self::Pcg(_) | Self::Xo(_) | Self::Secure => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mt_seq(seed: u32, mode_php: bool, n: usize) -> Vec<u32> {
        let mut s = RandState {
            php_mode: mode_php,
            ..RandState::default()
        };
        s.seed(seed);
        (0..n).map(|_| s.next_u32()).collect()
    }

    #[test]
    fn mt_matches_reference_crate() {
        use rand_mt::Mt;
        let mut reference = Mt::new(1234);
        for got in mt_seq(1234, false, 5000) {
            assert_eq!(got, reference.next_u32());
        }
    }

    #[test]
    fn mt_matches_php_vectors() {
        // ext/random/tests/02_engine/mt19937_value.phpt
        let v = mt_seq(1234, false, 10_001);
        // bin2hex(generate()) is the little-endian byte order
        assert_eq!(format!("{:08x}", v[10_000].swap_bytes()), "60fe95d9");
        // ext/random/tests/01_functions/mt_rand_value.phpt (MT_RAND_PHP)
        let php = mt_seq(12345678, true, 3);
        assert_eq!(php[0] >> 1, 1614640687);
        assert_eq!(php[1] >> 1, 1711027313);
        let std = mt_seq(12345678, false, 1);
        assert_eq!(std[0] >> 1, 527860569);
    }

    #[test]
    fn pcg_seed_and_state() {
        let r = pcg_seed128(1234);
        let st = r.state();
        assert_eq!(
            format!("{:016x}", ((st >> 64) as u64).swap_bytes()),
            "c6d571c37c41a8d1"
        );
        assert_eq!(
            format!("{:016x}", (st as u64).swap_bytes()),
            "345e7e82265d6e27"
        );
    }

    #[test]
    fn xoshiro_seed_state() {
        let r = Xoshiro256StarStar::seed_from_u64(1234);
        let words: Vec<String> = r
            .state()
            .chunks(8)
            .map(|w| w.iter().map(|b| format!("{b:02x}")).collect())
            .collect();
        assert_eq!(
            words,
            [
                "db1c182f1bf60cbb",
                "2465f04d36a1c797",
                "da25c09be4fabe33",
                "33a0d052f241624e"
            ]
        );
    }

    #[test]
    fn pcg_generate_sequence() {
        // pcgoneseq128xslrr64_value.phpt: 10000 draws, jump(1234567), one draw.
        let mut r = pcg_seed128(1234);
        for _ in 0..10_000 {
            r.next_u64();
        }
        pcg_advance(&mut r, 1_234_567);
        assert_eq!(
            format!("{:016x}", r.next_u64().swap_bytes()),
            "b88e2a0f23720a1d"
        );
    }

    #[test]
    fn xoshiro_generate_sequence() {
        // xoshiro256starstar_value.phpt
        let mut r = Xoshiro256StarStar::seed_from_u64(1234);
        for _ in 0..10_000 {
            r.next_u64();
        }
        r.jump();
        r.long_jump();
        assert_eq!(
            format!("{:016x}", r.next_u64().swap_bytes()),
            "1f197e9ca7969123"
        );
    }

    #[test]
    fn string_seed_vectors() {
        // pcgoneseq128xslrr64_seed.phpt / xoshiro256starstar_seed.phpt
        let rep8 = *b"\x01\x02\x03\x04\x05\x06\x07\x08";
        let mut pcg = pcg_seed128(u128::from_le_bytes([
            rep8[0], rep8[1], rep8[2], rep8[3], rep8[4], rep8[5], rep8[6], rep8[7], rep8[0],
            rep8[1], rep8[2], rep8[3], rep8[4], rep8[5], rep8[6], rep8[7],
        ]));
        assert_eq!(
            format!("{:016x}", ((pcg.state() >> 64) as u64).swap_bytes()),
            "7afbdfd5830d8250"
        );
        assert_eq!(
            format!("{:016x}", (pcg.state() as u64).swap_bytes()),
            "dfc50b6959b3bafc"
        );
        for _ in 0..1000 {
            pcg.next_u64();
        }
        assert_eq!(
            format!("{:016x}", pcg.next_u64().swap_bytes()),
            "c42016cd9005ef2e"
        );

        let mut seed = [0u8; 32];
        for (i, b) in seed.iter_mut().enumerate() {
            *b = (i % 8) as u8 + 1;
        }
        let mut xo = Xoshiro256StarStar::from_seed(seed);
        for _ in 0..1000 {
            xo.next_u64();
        }
        assert_eq!(
            format!("{:016x}", xo.next_u64().swap_bytes()),
            "90a025df9300cfd1"
        );
    }
}
