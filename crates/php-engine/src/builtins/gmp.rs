/*
 * ext/gmp: arbitrary-precision integers over `num_bigint`, and the `GMP` class.
 *
 * Every operation mirrors the GMP 6.3 call that `ext/gmp/gmp.c` makes, so
 * results (division rounding, bit numbering on negatives, the low-limb reads
 * in `gmp_fact`, the MPZ MT19937 stream) match the reference build.
 */

use crate::args::Arguments as CallArgs;
use crate::array::{ArrayHandle, BoxArray};
use std::rc::Rc;

use num_bigint::{BigInt, BigUint, Sign};
use num_integer::Integer as _;
use num_traits::{One, Signed, ToPrimitive, Zero};

use crate::array::{Key, ZArray};
use crate::class::ClassEntry;
use crate::object::{Extra, ZObj};
use crate::vm::Vm;
use crate::zval::{ZStr, Zval};

use super::classes::{NumWant, ObjectHandlers};
use super::extensions::ExtensionDefinition;
use super::{BuiltinClass, arg};

// ---- digit tables (`mp_dv_tab.c`) ---------------------------------------------------------

/// `__gmp_digit_value_tab`: index by byte, `0xff` = invalid. `offset == 0` is
/// the table for bases <= 36 (letters share 10..35); 208 gives the base>36
/// collating sequence `0-9A-Za-z` (A..Z = 10..35, a..z = 36..61).
const fn digit_table(offset: u8) -> [u8; 256] {
    let mut t = [0xffu8; 256];
    let mut c = 0usize;
    while c < 256 {
        let b = c as u8;
        t[c] = match b {
            b'0'..=b'9' => b.wrapping_sub(b'0'),
            b'A'..=b'Z' => b.wrapping_sub(b'A').wrapping_add(10),
            b'a'..=b'z' => b.wrapping_sub(b'a').wrapping_add(offset),
            _ => 0xff,
        };
        c += 1;
    }
    t
}

static DV_TAB: [u8; 256] = digit_table(10);
static DV_TAB_UPPER: [u8; 256] = digit_table(36);

/// `isspace` for the C locale.
fn is_space(c: u8) -> bool {
    matches!(c, b' ' | b'\t' | b'\n' | 0x0b | 0x0c | b'\r')
}

// ---- mpz_set_str / mpz_get_str --------------------------------------------------------------

/// `mpz_set_str`: base 0 infers 16/8/2 from a leading `0x`/`0`/`0b`, an
/// optional `-`, and inner whitespace is dropped. Returns None on a bad digit.
pub fn mpz_set_str(s: &[u8], base: i64) -> Option<BigInt> {
    let tab: &[u8; 256] = if base > 36 { &DV_TAB_UPPER } else { &DV_TAB };
    if base > 62 {
        return None;
    }
    let at = |i: usize| if i < s.len() { s[i] } else { 0 };
    let mut i = 0usize;
    while is_space(at(i)) {
        i += 1;
    }
    let mut negative = false;
    let mut c = at(i);
    i += 1;
    if c == b'-' {
        negative = true;
        c = at(i);
        i += 1;
    }
    let limit = if base == 0 { 10 } else { base };
    if tab[c as usize] as i64 >= limit {
        return None;
    }
    let mut base = base;
    if base == 0 {
        base = 10;
        if c == b'0' {
            base = 8;
            c = at(i);
            i += 1;
            if c == b'x' || c == b'X' {
                base = 16;
                c = at(i);
                i += 1;
            } else if c == b'b' || c == b'B' {
                base = 2;
                c = at(i);
                i += 1;
            }
        }
    }
    while c == b'0' || is_space(c) {
        c = at(i);
        i += 1;
    }
    if c == 0 {
        return Some(BigInt::zero());
    }
    let mut digits: Vec<u8> = Vec::new();
    loop {
        if !is_space(c) {
            let d = tab[c as usize];
            if (d as i64) >= base {
                return None;
            }
            digits.push(d);
        }
        if i >= s.len() {
            break;
        }
        c = s[i];
        i += 1;
    }
    let n = BigUint::from_radix_be(&digits, base as u32)?;
    let n = BigInt::from(n);
    Some(if negative { -n } else { n })
}

/// `mpz_get_str` with `num_to_text` per base (`mpz/get_str.c:47`): the
/// alphabet is lowercase up to 36, and the default uppercase-first one is
/// kept for 37..62 and for every negative base.
pub fn mpz_get_str(n: &BigInt, base: i64) -> String {
    const LOWER: &[u8] = b"0123456789abcdefghijklmnopqrstuvwxyz";
    const UPPER: &[u8] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";
    let (radix, alpha): (u32, &[u8]) = if base > 1 {
        if base <= 36 {
            (base as u32, LOWER)
        } else {
            (base as u32, UPPER)
        }
    } else if base > -2 {
        (10, LOWER)
    } else {
        // a negative base is its magnitude, alphabet unchanged
        ((-base) as u32, UPPER)
    };
    let (sign, mag) = n.clone().into_parts();
    let digits = mag.to_radix_be(radix);
    let mut s = String::with_capacity(digits.len() + 1);
    if sign == Sign::Minus {
        s.push('-');
    }
    for d in digits {
        s.push(alpha[d as usize] as char);
    }
    s
}

/// `mpz_get_si`: reads the low limb only, so values outside the signed long
/// range wrap exactly as GMP's do (`2^63` reads as 0).
pub fn mpz_get_si(n: &BigInt) -> i64 {
    if n.is_zero() {
        return 0;
    }
    let zl = n.magnitude().to_u64_digits().first().copied().unwrap_or(0);
    if n.sign() == Sign::Plus {
        (zl & i64::MAX as u64) as i64
    } else {
        -1 - ((zl.wrapping_sub(1) & i64::MAX as u64) as i64)
    }
}

/// `mpz_get_ui`: the least significant limb.
pub fn mpz_get_ui(n: &BigInt) -> u64 {
    if n.is_zero() {
        return 0;
    }
    n.magnitude().to_u64_digits().first().copied().unwrap_or(0)
}

/// `mpz_get_d` (`mpn_get_d` truncates toward zero). num-bigint's `to_f64`
/// rounds to nearest, so build the value from the top 53 bits instead.
pub fn mpz_get_d(n: &BigInt) -> f64 {
    if n.is_zero() {
        return 0.0;
    }
    let mag = n.magnitude();
    let bits = mag.bits();
    let v = if bits <= 64 {
        mag.to_u64_digits().first().copied().unwrap_or(0) as f64
    } else {
        let shift = bits - 53;
        let top = mag >> shift;
        (top.to_u64_digits().first().copied().unwrap_or(0) as f64) * 2f64.powi(shift as i32)
    };
    if n.sign() == Sign::Minus { -v } else { v }
}

/// `mpz_fits_si_p`.
fn fits_si(n: &BigInt) -> bool {
    n.to_i64().is_some()
}

// ---- division (mpz_tdiv / cdiv / fdiv) -------------------------------------------------------

/// `mpz_tdiv_qr`: quotient truncated toward zero, remainder takes a's sign.
fn tdiv_qr(a: &BigInt, b: &BigInt) -> (BigInt, BigInt) {
    (a / b, a % b)
}

/// `mpz_cdiv_qr`: quotient rounded toward +inf.
fn cdiv_qr(a: &BigInt, b: &BigInt) -> (BigInt, BigInt) {
    let mut q = a / b;
    let mut r = a % b;
    // ceil: the remainder must have the opposite sign to b
    if !r.is_zero() && (r.sign() == Sign::Plus) == (b.sign() == Sign::Plus) {
        q += 1;
        r -= b;
    }
    (q, r)
}

/// `mpz_fdiv_qr`: quotient rounded toward -inf.
fn fdiv_qr(a: &BigInt, b: &BigInt) -> (BigInt, BigInt) {
    num_integer::Integer::div_mod_floor(a, b)
}

/// `mpz_mod`: `r = a - b * floor(a / b)`; the result takes b's sign (mpz/mod.c
/// computes `mpz_tdiv_r` then adds |b| once when the remainder is negative).
fn mpz_mod(a: &BigInt, b: &BigInt) -> BigInt {
    let mut r = a % b;
    if r.sign() == Sign::Minus {
        // the divisor is used as an absolute value
        r += b.abs();
    }
    r
}

// ---- import / export -------------------------------------------------------------------------

fn host_little_endian() -> bool {
    cfg!(target_endian = "little")
}

/// `mpz_import(count, order, size, 0, data)`; `endian` 1 = big, -1 = little.
fn mpz_import(data: &[u8], count: usize, order: i32, size: usize, endian: i32) -> BigInt {
    let endian = if endian == 0 {
        if host_little_endian() { -1 } else { 1 }
    } else {
        endian
    };
    let mut bytes: Vec<u8> = Vec::with_capacity(count * size);
    // words go least-significant-first into `bytes`
    for i in 0..count {
        let word = if order >= 0 { count - 1 - i } else { i };
        let chunk = &data[word * size..(word + 1) * size];
        if endian >= 0 {
            bytes.extend(chunk.iter().rev());
        } else {
            bytes.extend_from_slice(chunk);
        }
    }
    BigInt::from(BigUint::from_bytes_le(&bytes))
}

/// `mpz_export(count, order, size, endian, 0, z)` into `count * size` bytes.
fn mpz_export(n: &BigInt, count: usize, order: i32, size: usize, endian: i32) -> Vec<u8> {
    let endian = if endian == 0 {
        if host_little_endian() { -1 } else { 1 }
    } else {
        endian
    };
    let mag = n.magnitude().to_bytes_le();
    let mut out = vec![0u8; count * size];
    for i in 0..count {
        // out word i holds value word `word`
        let word = if order >= 0 { count - 1 - i } else { i };
        let mut chunk = vec![0u8; size];
        for (k, b) in chunk.iter_mut().enumerate() {
            let idx = word * size + k;
            if idx < mag.len() {
                *b = mag[idx];
            }
        }
        let start = i * size;
        if endian >= 0 {
            for (k, b) in chunk.iter().rev().enumerate() {
                out[start + k] = *b;
            }
        } else {
            out[start..start + size].copy_from_slice(&chunk);
        }
    }
    out
}

/// `mpz_sizeinbase(n, 2)` (exact: base 2 is a power of two).
fn sizeinbase2(n: &BigInt) -> usize {
    if n.is_zero() {
        1
    } else {
        n.magnitude().bits() as usize
    }
}

// ---- the GMP MT19937 generator (rand/randmt.c, rand/randmts.c) -------------------------------

const MT_N: usize = 624;
const MT_M: usize = 397;
const MT_MATRIX_A: u32 = 0x9908_b0df;
const MT_MASK_1: u32 = 0x9d2c_5680;
const MT_MASK_2: u32 = 0xefc6_0000;
const WARM_UP: usize = 2000;

/// `default_state` of rand/randmt.c: the MT buffer for the unseeded generator.
static DEFAULT_STATE: [u32; MT_N] = [
    0xD247B233, 0x9E5AA8F1, 0x0FFA981B, 0x9DCB0980, 0x74200F2B, 0xA576D044, 0xE9F05ADF, 0x1538BFF5,
    0x59818BBF, 0xCF9E58D8, 0x09FCE032, 0x6A1C663F, 0x5116E78A, 0x69B3E0FA, 0x6D92D665, 0xD0A8BE98,
    0xF669B734, 0x41AC1B68, 0x630423F1, 0x4B8D6B8A, 0xC2C46DD7, 0x5680747D, 0x43703E8F, 0x3B6103D2,
    0x49E5EB3F, 0xCBDAB4C1, 0x9C988E23, 0x747BEE0B, 0x9111E329, 0x9F031B5A, 0xECCA71B9, 0x2AFE4EF8,
    0x8421C7ED, 0xAC89AFF1, 0xAED90DF3, 0x2DD74F01, 0x14906A13, 0x75873FA9, 0xFF83F877, 0x5028A0C9,
    0x11B4C41D, 0x7CAEDBC4, 0x8672D0A7, 0x48A7C109, 0x8320E59F, 0xBC0B3D5F, 0x75A30886, 0xF9E0D128,
    0x41AF7580, 0x239BB94D, 0xC67A3C81, 0x74EEBD6E, 0xBC02B53C, 0x727EA449, 0x6B8A2806, 0x5853B0DA,
    0xBDE032F4, 0xCE234885, 0x320D6145, 0x48CC053F, 0x00DBC4D2, 0xD55A2397, 0xE1059B6F, 0x1C3E05D1,
    0x09657C64, 0xD07CB661, 0x6E982E34, 0x6DD1D777, 0xEDED1071, 0xD79DFD65, 0xF816DDCE, 0xB6FAF1E4,
    0x1C771074, 0x311835BD, 0x18F952F7, 0xF8F40350, 0x4ECED354, 0x7C8AC12B, 0x31A9994D, 0x4FD47747,
    0xDC227A23, 0x6DFAFDDF, 0x6796E748, 0x0C6F634F, 0xF992FA1D, 0x4CF670C9, 0x067DFD31, 0xA7A3E1A5,
    0x8CD7D9DF, 0x972CCB34, 0x67C82156, 0xD548F6A8, 0x045CEC21, 0xF3240BFB, 0xDEF656A7, 0x43DE08C5,
    0xDAD1F92F, 0x3726C56B, 0x1409F19A, 0x942FD147, 0xB926749C, 0xADDC31B8, 0x53D0D869, 0xD1BA52FE,
    0x6722DF8C, 0x22D95A74, 0x7DC1B52A, 0x1DEC6FD5, 0x7262874D, 0x0A725DC9, 0xE6A8193D, 0xA052835A,
    0xDC9AD928, 0xE59EBB90, 0x70DBA9FF, 0xD612749D, 0x5A5A638C, 0x6086EC37, 0x2A579709, 0x1449EA3A,
    0xBC8E3C06, 0x2F900666, 0xFBE74FD1, 0x6B35B911, 0xF8335008, 0xEF1E979D, 0x738AB29D, 0xA2DC0FDC,
    0x7696305D, 0xF5429DAC, 0x8C41813B, 0x8073E02E, 0xBEF83CCD, 0x7B50A95A, 0x05EE5862, 0x00829ECE,
    0x8CA1958C, 0xBE4EA2E2, 0x4293BB73, 0x656F7B23, 0x417316D8, 0x4467D7CF, 0x2200E63B, 0x109050C8,
    0x814CBE47, 0x36B1D4A8, 0x36AF9305, 0x308327B3, 0xEBCD7344, 0xA738DE27, 0x5A10C399, 0x4142371D,
    0x64A18528, 0x0B31E8B2, 0x641057B9, 0x6AFC363B, 0x108AD953, 0x9D4DA234, 0x0C2D9159, 0x1C8A1A1F,
    0x310C66BA, 0x87AA1070, 0xDAC832FF, 0x0A433422, 0x7AF15812, 0x2D8D9BD0, 0x995A25E9, 0x25326CAC,
    0xA34384DB, 0x4C8421CC, 0x4F0315EC, 0x29E8649E, 0xA7732D6F, 0x2E94D3E3, 0x7D98A340, 0x397C4D74,
    0x659DB4DE, 0x747D4E9A, 0xD9DB8435, 0x4659DBE9, 0x313E6DC5, 0x29D104DC, 0x9F226CBA, 0x452F18B0,
    0xD0BC5068, 0x844CA299, 0x782B294E, 0x4AE2EB7B, 0xA4C475F8, 0x70A81311, 0x4B3E8BCC, 0x7E20D4BA,
    0xABCA33C9, 0x57BE2960, 0x44F9B419, 0x2E567746, 0x72EB757A, 0x102CC0E8, 0xB07F32B9, 0xD0DABD59,
    0xBA85AD6B, 0xF3E20667, 0x98D77D81, 0x197AFA47, 0x518EE9AC, 0xE10CE5A2, 0x01CF2C2A, 0xD3A3AF3D,
    0x16DDFD65, 0x669232F8, 0x1C50A301, 0xB93D9151, 0x9354D3F4, 0x847D79D0, 0xD5FE2EC6, 0x1F7B0610,
    0xFA6B90A5, 0xC5879041, 0x2E7DC05E, 0x423F1F32, 0xEF623DDB, 0x49C13280, 0x98714E92, 0xC7B6E4AD,
    0xC4318466, 0x0737F312, 0x4D3C003F, 0x9ACC1F1F, 0x5F1C926D, 0x085FA771, 0x185A83A2, 0xF9AA159D,
    0x0B0B0132, 0xF98E7A43, 0xCD9EBDBE, 0x0190CB29, 0x10D93FB6, 0x3B8A4D97, 0x66A65A41, 0xE43E766F,
    0x77BE3C41, 0xB9686364, 0xCB36994D, 0x6846A287, 0x567E77F7, 0x36178DD8, 0xBDE6B1F2, 0xB6EFDC64,
    0x82950324, 0x42053F47, 0xC09BE51C, 0x0942D762, 0x35F92C7F, 0x367DEC61, 0x6EE3D983, 0xDBAAF78A,
    0x265D2C47, 0x8EB4BF5C, 0x33B232D7, 0xB0137E77, 0x373C39A7, 0x8D2B2E76, 0xC7510F01, 0x50F9E032,
    0x7B1FDDDB, 0x724C2AAE, 0xB10ECB31, 0xCCA3D1B8, 0x7F0BCF10, 0x4254BBBD, 0xE3F93B97, 0x2305039B,
    0x53120E22, 0x1A2F3B9A, 0x0FDDBD97, 0x0118561E, 0x0A798E13, 0x9E0B3ACD, 0xDB6C9F15, 0xF512D0A2,
    0x9E8C3A28, 0xEE2184AE, 0x0051EC2F, 0x2432F74F, 0xB0AA66EA, 0x55128D88, 0xF7D83A38, 0x4DAE8E82,
    0x3FDC98D6, 0x5F0BD341, 0x7244BE1D, 0xC7B48E78, 0x2D473053, 0x43892E20, 0xBA0F1F2A, 0x524D4895,
    0x2E10BCB1, 0x4C372D81, 0x5C3E50CD, 0xCF61CC2E, 0x931709AB, 0x81B3AEFC, 0x39E9405E, 0x7FFE108C,
    0x4FBB3FF8, 0x06ABE450, 0x7F5BF51E, 0xA4E3CDFD, 0xDB0F6C6F, 0x159A1227, 0x3B9FED55, 0xD20B6F7F,
    0xFBE9CC83, 0x64856619, 0xBF52B8AF, 0x9D7006B0, 0x71165BC6, 0xAE324AEE, 0x29D27F2C, 0x794C2086,
    0x74445CE2, 0x782915CC, 0xD4CE6886, 0x3289AE7C, 0x53DEF297, 0x4185F7ED, 0x88B72400, 0x3C09DC11,
    0xBCE3AAB6, 0x6A75934A, 0xB267E399, 0x000DF1BF, 0x193BA5E2, 0xFA3E1977, 0x179E14F6, 0x1EEDE298,
    0x691F0B06, 0xB84F78AC, 0xC1C15316, 0xFFFF3AD6, 0x0B457383, 0x518CD612, 0x05A00F3E, 0xD5B7D275,
    0x4C5ECCD7, 0xE02CD0BE, 0x5558E9F2, 0x0C89BBF0, 0xA3D96227, 0x2832D2B2, 0xF667B897, 0xD4556554,
    0xF9D2F01F, 0xFA1E3FAE, 0x52C2E1EE, 0xE5451F31, 0x7E849729, 0xDABDB67A, 0x54BF5E7E, 0xF831C271,
    0x5F1A17E3, 0x9D140AFE, 0x92741C47, 0x48CFABCE, 0x9CBBE477, 0x9C3EE57F, 0xB07D4C39, 0xCC21BCE2,
    0x697708B1, 0x58DA2A6B, 0x2370DB16, 0x6E641948, 0xACC5BD52, 0x868F24CC, 0xCA1DB0F5, 0x4CADA492,
    0x3F443E54, 0xC4A4D5E9, 0xF00AD670, 0xE93C86E0, 0xFE90651A, 0xDDE532A3, 0xA66458DF, 0xAB7D7151,
    0x0E2E775F, 0xC9109F99, 0x8D96D59F, 0x73CEF14C, 0xC74E88E9, 0x02712DC0, 0x04F41735, 0x2E5914A2,
    0x59F4B2FB, 0x0287FC83, 0x80BC0343, 0xF6B32559, 0xC74178D4, 0xF1D99123, 0x383CCC07, 0xACC0637D,
    0x0863A548, 0xA6FCAC85, 0x2A13EFF0, 0xAF2EEDB1, 0x41E72750, 0xE0C6B342, 0x5DA22B46, 0x635559E0,
    0xD2EA40AC, 0x10AA98C0, 0x19096497, 0x112C542B, 0x2C85040C, 0xA868E7D0, 0x6E260188, 0xF596D390,
    0xC3BB5D7A, 0x7A2AA937, 0xDFD15032, 0x6780AE3B, 0xDB5F9CD8, 0x8BD266B0, 0x7744AF12, 0xB463B1B0,
    0x589629C9, 0xE30DBC6E, 0x880F5569, 0x209E6E16, 0x9DECA50C, 0x02987A57, 0xBED3EA57, 0xD3A678AA,
    0x70DD030D, 0x0CFD9C5D, 0x92A18E99, 0xF5740619, 0x7F6F0A7D, 0x134CAF9A, 0x70F5BAE4, 0x23DCA7B5,
    0x4D788FCD, 0xC7F07847, 0xBCF77DA1, 0x9071D568, 0xFC627EA1, 0xAE004B77, 0x66B54BCB, 0x7EF2DAAC,
    0xDCD5AC30, 0xB9BDF730, 0x505A97A7, 0x9D881FD3, 0xADB796CC, 0x94A1D202, 0x97535D7F, 0x31EC20C0,
    0xB1887A98, 0xC1475069, 0xA6F73AF3, 0x71E4E067, 0x46A569DE, 0xD2ADE430, 0x6F0762C7, 0xF50876F4,
    0x53510542, 0x03741C3E, 0x53502224, 0xD8E54D60, 0x3C44AB1A, 0x34972B46, 0x74BFA89D, 0xD7D768E0,
    0x37E605DC, 0xE13D1BDF, 0x5051C421, 0xB9E057BE, 0xB717A14C, 0xA1730C43, 0xB99638BE, 0xB5D5F36D,
    0xE960D9EA, 0x6B1388D3, 0xECB6D3B6, 0xBDBE8B83, 0x2E29AFC5, 0x764D71EC, 0x4B8F4F43, 0xC21DDC00,
    0xA63F657F, 0x82678130, 0xDBF535AC, 0xA594FC58, 0x942686BC, 0xBD9B657B, 0x4A0F9B61, 0x44FF184F,
    0x38E10A2F, 0x61910626, 0x5E247636, 0x7106D137, 0xC62802F0, 0xBD1D1F00, 0x7CC0DCB2, 0xED634909,
    0xDC13B24E, 0x9799C499, 0xD77E3D6A, 0x14773B68, 0x967A4FB7, 0x35EECFB1, 0x2A5110B8, 0xE2F0AF94,
    0x9D09DEA5, 0x20255D27, 0x5771D34B, 0xE1089EE4, 0x246F330B, 0x8F7CAEE5, 0xD3064712, 0x75CAFBEE,
    0xB94F7028, 0xED953666, 0x5D1975B4, 0x5AF81271, 0x13BE2025, 0x85194659, 0x30805331, 0xEC9D46C0,
    0xBC027C36, 0x2AF84188, 0xC2141B80, 0xC02B1E4A, 0x04D36177, 0xFC50E9D7, 0x39CE79DA, 0x917E0A00,
    0xEF7A0BF4, 0xA98BD8D1, 0x19424DD2, 0x9439DF1F, 0xC42AF746, 0xADDBE83E, 0x85221F0D, 0x45563E90,
    0x9095EC52, 0x77887B25, 0x8AE46064, 0xBD43B71A, 0xBB541956, 0x7366CF9D, 0xEE8E1737, 0xB5A727C9,
    0x5076B3E7, 0xFC70BACA, 0xCE135B75, 0xC4E91AA3, 0xF0341911, 0x53430C3F, 0x886B0824, 0x6BB5B8B7,
    0x33E21254, 0xF193B456, 0x5B09617F, 0x215FFF50, 0x48D97EF1, 0x356479AB, 0x6EA9DDC4, 0x0D352746,
    0xA2F5CE43, 0xB226A1B3, 0x1329EA3C, 0x7A337CC2, 0xB5CCE13D, 0x563E3B5B, 0x534E8E8F, 0x561399C9,
    0xE1596392, 0xB0F03125, 0x4586645B, 0x1F371847, 0x94EAABD1, 0x41F97EDD, 0xE3E5A39B, 0x71C774E2,
    0x507296F4, 0x5960133B, 0x7852C494, 0x3F5B2691, 0xA3F87774, 0x5A7AF89E, 0x17DA3F28, 0xE9D9516D,
    0xFCC1C1D5, 0xE4618628, 0x04081047, 0xD8E4DB5F, 0xDC380416, 0x8C4933E2, 0x95074D53, 0xB1B0032D,
    0xCC8102EA, 0x71641243, 0x98D6EB6A, 0x90FEC945, 0xA0914345, 0x6FAB037D, 0x70F49C4D, 0x05BF5B0E,
    0x927AAF7F, 0xA1940F61, 0xFEE0756F, 0xF815369F, 0x5C00253B, 0xF2B9762F, 0x4AEB3CCC, 0x1069F386,
    0xFBA4E7B9, 0x70332665, 0x6BCA810E, 0x85AB8058, 0xAE4B2B2F, 0x9D120712, 0xBEE8EACB, 0x776A1112,
];

pub struct RandState {
    mt: Vec<u32>,
    mti: usize,
}

fn mt_recalc_buffer(mt: &mut [u32]) {
    for kk in 0..MT_N - MT_M {
        let y = (mt[kk] & 0x8000_0000) | (mt[kk + 1] & 0x7fff_ffff);
        mt[kk] = mt[kk + MT_M] ^ (y >> 1) ^ if y & 1 != 0 { MT_MATRIX_A } else { 0 };
    }
    for kk in MT_N - MT_M..MT_N - 1 {
        let y = (mt[kk] & 0x8000_0000) | (mt[kk + 1] & 0x7fff_ffff);
        mt[kk] = mt[kk - (MT_N - MT_M)] ^ (y >> 1) ^ if y & 1 != 0 { MT_MATRIX_A } else { 0 };
    }
    let y = (mt[MT_N - 1] & 0x8000_0000) | (mt[0] & 0x7fff_ffff);
    mt[MT_N - 1] = mt[MT_M - 1] ^ (y >> 1) ^ if y & 1 != 0 { MT_MATRIX_A } else { 0 };
}

impl Default for RandState {
    /// `gmp_init_random`: seeded once from the OS; the sequence itself is
    /// not reproducible (only `gmp_random_seed` makes it so).
    fn default() -> RandState {
        let mut buf = [0u8; 8];
        let seed = match std::fs::File::open("/dev/urandom")
            .and_then(|mut f| std::io::Read::read_exact(&mut f, &mut buf))
        {
            Ok(()) => u64::from_le_bytes(buf),
            // php_random_generate_fallback_seed's shape: time + pid
            Err(_) => {
                let t = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_nanos() as u64)
                    .unwrap_or(0);
                t ^ ((crate::platform::process_id() as u64) << 32)
            }
        };
        RandState::from_seed(&BigInt::from(seed))
    }
}

impl RandState {
    /// `randseed_mt`.
    fn from_seed(seed: &BigInt) -> RandState {
        let modulus = (BigInt::one() << 19937) - BigInt::from(20027);
        let mut seed1 = mpz_mod(seed, &modulus) + 2u32;
        mangle_seed(&mut seed1);
        let mut mt = vec![0u32; MT_N];
        mt[0] = if seed1.bit(19936) { 0x8000_0000 } else { 0 };
        seed1.set_bit(19936, false);
        // mpz_export(order -1, size 4, endian 0, nail 32)
        let words = export_words(&seed1);
        for (slot, word) in mt[1..].iter_mut().zip(words) {
            *slot = word;
        }
        for _ in 0..WARM_UP / MT_N {
            mt_recalc_buffer(&mut mt);
        }
        RandState {
            mt,
            mti: WARM_UP % MT_N,
        }
    }

    /// `gmp_randinit_default`: the fixed `default_state` table, unseeded.
    /// `mpz_millerrabin`'s extra rounds start from exactly this state.
    fn default_state() -> RandState {
        RandState {
            mt: DEFAULT_STATE.to_vec(),
            mti: WARM_UP % MT_N,
        }
    }

    fn next_random(&mut self) -> u32 {
        if self.mti >= MT_N {
            mt_recalc_buffer(&mut self.mt);
            self.mti = 0;
        }
        let mut y = self.mt[self.mti];
        self.mti += 1;
        y ^= y >> 11;
        y ^= (y << 7) & MT_MASK_1;
        y ^= (y << 15) & MT_MASK_2;
        y ^= y >> 18;
        y
    }

    /// `_gmp_rand(dest, rstate, nbits)` for 64-bit limbs.
    fn rand_bits(&mut self, nbits: usize) -> BigInt {
        let nlimbs = nbits / 64;
        let rbits = nbits % 64;
        let mut words: Vec<u64> = Vec::with_capacity(nlimbs + 1);
        for _ in 0..nlimbs {
            let lo = self.next_random() as u64;
            let hi = self.next_random() as u64;
            words.push(lo | (hi << 32));
        }
        if rbits != 0 {
            if rbits < 32 {
                let y = self.next_random() as u64;
                words.push(y & ((1u64 << rbits) - 1));
            } else {
                let mut v = self.next_random() as u64;
                if rbits > 32 {
                    let hi = self.next_random() as u64;
                    v |= (hi & ((1u64 << (rbits - 32)) - 1)) << 32;
                }
                words.push(v);
            }
        }
        let mut limbs: Vec<u32> = Vec::with_capacity(words.len() * 2);
        for w in words {
            limbs.push(w as u32);
            limbs.push((w >> 32) as u32);
        }
        BigInt::from(BigUint::from_slice(&limbs))
    }

    /// `mpz_urandomm`.
    fn urandomm(&mut self, n: &BigInt) -> BigInt {
        let abs = n.magnitude();
        let limbs = abs.to_u64_digits();
        let size = limbs.len();
        let nh = *limbs.last().unwrap();
        let pow2 = nh.is_power_of_two() && limbs[..size - 1].iter().all(|w| *w == 0);
        let nbits = size * 64 - nh.leading_zeros() as usize - usize::from(pow2);
        if nbits == 0 {
            // n == 1
            return BigInt::zero();
        }
        let mut count = 80;
        loop {
            let r = self.rand_bits(nbits);
            if r < *n {
                return r;
            }
            count -= 1;
            if count == 0 {
                return r - n;
            }
        }
    }
}

/// `mpz_export(..., order -1, size 4, endian 0, nail 32, seed1)`: the 32-bit
/// words of the seed, least significant first, trailing zeros dropped.
fn export_words(n: &BigInt) -> Vec<u32> {
    let mag = n.magnitude().to_bytes_le();
    let mut out = Vec::new();
    let mut i = 0;
    while i < mag.len() {
        let mut w = 0u32;
        for k in 0..4 {
            if i + k < mag.len() {
                w |= (mag[i + k] as u32) << (8 * k);
            }
        }
        out.push(w);
        i += 4;
    }
    while out.last().is_some_and(|w| *w == 0) {
        out.pop();
    }
    out
}

/// `mangle_seed`: `r = r^1074888996 mod (2^19937 - 20023)`.
fn mangle_seed(r: &mut BigInt) {
    let e: u64 = 0x4011_8124;
    let mut bit: u64 = 0x2000_0000;
    let b = r.clone();
    // `reduce`: r mod 2^19937, plus 20023 * floor(r / 2^19937), until the
    // quotient is zero.
    fn reduce(r: &mut BigInt) {
        loop {
            let t: BigInt = &*r >> 19937usize;
            if t.is_zero() {
                break;
            }
            let low = r.clone() - (&t << 19937);
            *r = low + &t * 20023u32;
        }
    }
    loop {
        *r *= r.clone();
        reduce(r);
        if e & bit != 0 {
            *r *= &b;
            reduce(r);
        }
        bit >>= 1;
        if bit == 0 {
            break;
        }
    }
}

// ---- primality (mpz/pprime_p.c, mpz/millerrabin.c, mpz/stronglucas.c) ------------------------

/// `isprime` from pprime_p.c: trial division by odd numbers (t >= 3, odd).
fn isprime(t: u64) -> bool {
    let mut d = 3u64;
    loop {
        let q = t / d;
        let r = t - q * d;
        if q < d {
            return true;
        }
        if r == 0 {
            return false;
        }
        d += 2;
    }
}

/// `mpz_probab_prime_p`.
pub fn probab_prime_p(n: &BigInt, reps: i64) -> i64 {
    const MILLION: u64 = 1_000_000;
    let mut nn = n.clone();
    if nn <= BigInt::from(MILLION) {
        if nn.magnitude() <= &BigUint::from(MILLION) {
            let n0 = mpz_get_ui(&nn);
            let is_prime = if n0 & u64::from(n0 > 1) != 0 {
                isprime(n0)
            } else {
                n0 == 2
            };
            return if is_prime { 2 } else { 0 };
        }
        // negative: negate and fall out
        nn = -nn;
    }
    if nn.is_even() {
        return 0;
    }
    // PP for 64-bit limbs: 3*5*7*...*53, so a divisor of the remainder
    // divides n (pprime_p.c:73)
    {
        let r = mod_u64(&nn, 0xE221_F97C_30E9_4E1D);
        for p in [3u64, 5, 7, 11, 13, 17, 19, 23, 29, 31, 37, 41, 43, 47, 53] {
            if r.is_multiple_of(p) {
                return 0;
            }
        }
    }
    // more dividing: collect small primes until their product overflows a
    // limb, divide n by the product, and look for factors in the remainder
    {
        let mut primes: [u64; 15] = [0; 15];
        let mut nprimes = 0usize;
        let mut p: u128 = 1;
        let ln2 = sizeinbase2(&nn) as u64;
        let mut q = 59u64; // PP_FIRST_OMITTED for 64-bit limbs
        while q < ln2 {
            if isprime(q) {
                let prod = p * q as u128;
                if prod > u64::MAX as u128 {
                    let r = mod_u64(&nn, p as u64);
                    while nprimes > 0 {
                        nprimes -= 1;
                        if r.is_multiple_of(primes[nprimes]) {
                            return 0;
                        }
                    }
                    p = q as u128;
                    nprimes = 0;
                } else {
                    p = prod;
                }
                primes[nprimes] = q;
                nprimes += 1;
            }
            q += 2;
        }
    }
    millerrabin(&nn, reps)
}

fn mod_u64(n: &BigInt, m: u64) -> u64 {
    (n % BigInt::from(m)).to_u64().unwrap_or(0)
}

/// `mpz_millerrabin`: BPSW first, then `reps - 24` random rounds once past
/// 35*2^46.
fn millerrabin(n: &BigInt, mut reps: i64) -> i64 {
    // millerrabin.c: k = mpn_scan1(nm, 0), q = nm >> k, then ++k
    let nm: BigInt = n >> 1usize;
    let k = nm.trailing_zeros().unwrap_or(0);
    let q: BigInt = &nm >> k as usize;
    let k = k + 1;
    let is_prime = mr_round(n, &BigInt::from(2u32), &q, k) && stronglucas(n);
    if is_prime {
        // 35 * 2^46
        if *n < (BigInt::from(35u64) << 46) {
            return 2;
        }
        reps -= 24;
        if reps > 0 {
            // gmp_randinit_default() is the fixed default_state buffer, so
            // the extra bases are reproducible.
            let mut rs = RandState::default_state();
            let nm = (n - 5u32) >> 1usize; // (n-5)/2, the urandomm modulus
            loop {
                let x = rs.urandomm(&nm) + 3u32;
                if !mr_round(n, &x, &q, k) {
                    return 0;
                }
                reps -= 1;
                if reps <= 0 {
                    break;
                }
            }
        }
        return 1;
    }
    0
}

/// One Miller-Rabin round with base `x`.
fn mr_round(n: &BigInt, x: &BigInt, q: &BigInt, k: u64) -> bool {
    let mut y = x.modpow(q, n);
    if y.is_one() || mod_eq_m1(&y, n) {
        return true;
    }
    for _ in 1..k {
        y = y.modpow(&BigInt::from(2u32), n);
        if mod_eq_m1(&y, n) {
            return true;
        }
    }
    false
}

fn mod_eq_m1(x: &BigInt, m: &BigInt) -> bool {
    x.sign() == Sign::Plus && *x == m - 1u32
}

/// `mpz_stronglucas` (BPSW's Lucas half), with the D selection chain.
fn stronglucas(n: &BigInt) -> bool {
    let pow2 = |x: u64| x.is_power_of_two();
    let jacobi_13_is_negative = || {
        // (13/n) = -1 iff n = 2,5,6,7,8,11 (mod 13)
        let g = mod_u64(n, 13);
        let v = (g - (g >> 3)) & 7;
        v > 4 || v == 2
    };
    let jacobi_17_is_negative = || {
        // (17/n) = -1 iff n != +-1,+-2,+-4,+-8 (mod 17)
        let g = mod_u64(n, 17);
        !pow2(g) && !pow2(17 - g)
    };

    // (5/n) = -1 iff n = 2 or 3 (mod 5): the Fibonacci shortcut
    if mod_u64(n, 5) & 2 != 0 {
        return strongfibo(n);
    }
    let d: u64 = if !pow2(mod_u64(n, 7)) {
        7 // Q = 2
    } else if oddjacobi_ui(n, 11) == -1 {
        11 // Q = 3
    } else if jacobi_13_is_negative() {
        13 // Q = -3
    } else if mod_u64(n, 3) == 2 {
        15 // Q = 4
    } else if jacobi_17_is_negative() {
        17 // Q = -4
    } else {
        // a square would never be found by the D search
        if n.magnitude().to_u64_digits().first().copied().unwrap_or(0) & 6 == 0 && perfect_square(n)
        {
            return false;
        }
        let maxd = max_d(n);
        let mut ddiff: u64 = 4;
        let mut dd = 19u64;
        loop {
            let jac = oddjacobi_ui(n, dd);
            if jac != 1 {
                if jac == 0 {
                    return false;
                }
                break;
            }
            if dd >= maxd {
                return true;
            }
            dd += ddiff;
            ddiff = 6 - ddiff;
        }
        dd
    };
    // D = P^2 - 4Q with P = 1; Q = (1 - D)/4, D the alternating magnitude
    let q = if d & 2 != 0 {
        (d >> 2) as i64 + 1
    } else {
        -((d >> 2) as i64)
    };
    let b0 = scan0(n, 0);
    lucas_test(n, q, b0)
}

/// `maxD` of stronglucas.c: an approximation of n's square root for one or
/// two limbs, otherwise the limb maximum.
fn max_d(n: &BigInt) -> u64 {
    let limbs = n.magnitude().to_u64_digits();
    match limbs.len() {
        1 => {
            let x = limbs[0];
            if x <= 2 {
                return x;
            }
            let s = (64 - x.leading_zeros()) >> 1;
            (1u64 << (s - 1)) + (x >> 1 >> s)
        }
        2 => {
            let v: BigUint = n.magnitude().clone();
            num_integer::Roots::sqrt(&v)
                .to_u64_digits()
                .first()
                .copied()
                .unwrap_or(0)
        }
        _ => u64::MAX,
    }
}

/// `mpz_oddjacobi_ui`: the Jacobi symbol (b/a) for odd a > 1.
fn oddjacobi_ui(b: &BigInt, a: u64) -> i32 {
    let b_rem = mod_u64(b, a);
    if b_rem == 0 {
        return 0;
    }
    jacobi_u64(b_rem, a)
}

/// `mpn_jacobi_base` over two limbs.
fn jacobi_u64(mut a: u64, mut b: u64) -> i32 {
    // both odd, a < b and both nonzero here
    let mut result = 1i32;
    loop {
        while a & 1 == 0 {
            a >>= 1;
            let r = b & 7;
            if r == 3 || r == 5 {
                result = -result;
            }
        }
        std::mem::swap(&mut a, &mut b);
        if a & 3 == 3 && b & 3 == 3 {
            result = -result;
        }
        a %= b;
        if a == 0 {
            return if b == 1 { result } else { 0 };
        }
    }
}

/// `mpn_strongfibo`: the strong Lucas test with parameters (P,Q) = (1,-1).
fn strongfibo(n: &BigInt) -> bool {
    lucas_test(n, -1, scan0(n, 0))
}

/// The strong Lucas test: `mpz_lucas_mod` followed by the V_{2k} loop of
/// `mpz_stronglucas`.
fn lucas_test(n: &BigInt, q: i64, b0: i64) -> bool {
    let (mut v, mut qk) = match lucas_mod(n, q, b0) {
        // U or V came out 0 (mod n): the number passes
        None => return true,
        Some(st) => st,
    };
    let mut b0 = b0 - 1;
    if b0 != 0 {
        loop {
            // V_{2k} = V_k^2 - 2 Q^k
            let t2 = &v * &v - 2u32 * &qk;
            v = &t2 % n;
            if v.is_zero() {
                break;
            }
            b0 -= 1;
            if b0 == 0 {
                break;
            }
            // Q^{2k} = (Q^k)^2
            qk = (&qk * &qk) % n;
        }
    }
    b0 != 0
}

/// `mpz_lucas_mod`: None when the test already passed (its `res == 1`), else
/// `(V_k, Q^k)`. Here `v` holds U_k and `qk` U_{k-1}, as the C reuses them.
fn lucas_mod(n: &BigInt, q: i64, b0: i64) -> Option<(BigInt, BigInt)> {
    let mut v = BigInt::one(); // U1 = 1
    let bs = sizeinbase2(n) as i64 - 2;
    if bs < b0 {
        // n = 2^b0 - 1
        return Some((v, BigInt::from(q)));
    }
    let mut qk = BigInt::one(); // U2 = 1
    let mut bits = bs;
    let mut t1;
    let mut t2;
    loop {
        t1 = &qk * &qk; // U_{k+1}^2
        qk = &v - &qk; // |U_{k+1} - U_k|
        t2 = &qk * &qk; // |U_{k+1} - U_k|^2
        qk = &v * &v; // U_k^2
        t2 = &t1 - &t2; // U_{2k}
        if q > 0 {
            t1 -= &qk * q as u64;
        } else {
            t1 += &qk * (-q) as u64;
        }
        if n.bit(bits as u64) {
            // U_{2k+2} = U_{2k+1} - Q*U_{2k}
            t2 *= q;
            t2 = &t1 - &t2;
            std::mem::swap(&mut t1, &mut t2);
        }
        qk = &t1 % n;
        v = &t2 % n;
        bits -= 1;
        if bits < b0 {
            break;
        }
    }
    if qk.is_zero() {
        return None;
    }
    // V_k = U_k - 2Q*U_{k-1}
    let t1 = &qk - 2i64 * q * &v;
    v = &t1 % n;
    if v.is_zero() {
        return None;
    }
    if b0 > 1 {
        // Q^k = (V_k^2 - U_k^2)/4 + Q*U_k^2
        let u = &qk * &qk;
        let mut t2 = &t1 * &t1;
        t2 -= &u;
        // mpz_tdiv_q_2exp truncates toward zero; `>>` would floor
        t2 /= 4u32;
        if q > 0 {
            t2 += &u * q as u64;
        } else {
            t2 -= &u * (-q) as u64;
        }
        qk = &t2 % n;
    }
    Some((v, qk))
}

/// `mpz_jacobi` / `mpz_legendre` / `mpz_kronecker` (one implementation).
pub fn jacobi(a: &BigInt, b: &BigInt) -> i32 {
    if b.is_zero() {
        return if a.magnitude().is_one() { 1 } else { 0 };
    }
    if a.is_zero() {
        return if b.magnitude().is_one() { 1 } else { 0 };
    }
    if a.is_even() && b.is_even() {
        return 0;
    }
    let mut result = 1i32;
    let mut a = a.clone();
    let mut b = b.clone();
    if b.sign() == Sign::Minus {
        // (a/-1) = -1 if a < 0
        if a.sign() == Sign::Minus {
            result = -result;
        }
        b = -b;
    }
    // strip low zeros from b, applying (2/b)
    let btwos = b.trailing_zeros().unwrap_or(0);
    b >>= btwos;
    if btwos % 2 == 1 {
        let r = &b % 8u32;
        if r == BigInt::from(3u32) || r == BigInt::from(5u32) {
            result = -result;
        }
    }
    if a.sign() == Sign::Minus {
        // (-1/b) = -1 iff b = 3 (mod 4)
        if &b % 4u32 == BigInt::from(3u32) {
            result = -result;
        }
        a = -a;
    }
    // strip low zeros from a, applying (2/a)
    let atwos = a.trailing_zeros().unwrap_or(0);
    a >>= atwos;
    if atwos % 2 == 1 {
        let r = &b % 8u32;
        if r == BigInt::from(3u32) || r == BigInt::from(5u32) {
            result = -result;
        }
    }
    a = mpz_mod(&a, &b);
    loop {
        if a.is_zero() {
            return if b.is_one() { result } else { 0 };
        }
        while a.is_even() {
            a >>= 1;
            let r = &b % 8u32;
            if r == BigInt::from(3u32) || r == BigInt::from(5u32) {
                result = -result;
            }
        }
        std::mem::swap(&mut a, &mut b);
        if &a % 4u32 == BigInt::from(3u32) && &b % 4u32 == BigInt::from(3u32) {
            result = -result;
        }
        a = mpz_mod(&a, &b);
    }
}

// ---- bit helpers (two's complement, like GMP) -----------------------------------------------

fn scan1(n: &BigInt, start: u64) -> i64 {
    // negative numbers have infinite leading ones
    if n.sign() == Sign::Minus {
        let m = -n - 1u32; // zeros of m are the ones of n
        return match m.trailing_zeros() {
            None => start as i64,
            Some(z) => z.max(start) as i64,
        };
    }
    let mut i = start;
    loop {
        if n.bit(i) {
            return i as i64;
        }
        i += 1;
        if i > n.magnitude().bits() + 1 {
            return -1;
        }
    }
}

fn scan0(n: &BigInt, start: u64) -> i64 {
    if n.sign() == Sign::Minus {
        // bits are 1 where |n|-1 has zeros
        let m = -n - 1u32;
        return match m.trailing_zeros() {
            None => start as i64,
            Some(z) => z.max(start) as i64,
        };
    }
    let mut i = start;
    loop {
        if !n.bit(i) {
            return i as i64;
        }
        i += 1;
    }
}

/// `mpz_popcount`: -1 for negatives (infinite ones in two's complement).
fn mpz_popcount(n: &BigInt) -> i64 {
    if n.sign() == Sign::Minus {
        -1
    } else {
        n.magnitude().count_ones() as i64
    }
}

/// `mpz_hamdist`: -1 when the signs differ.
fn mpz_hamdist(a: &BigInt, b: &BigInt) -> i64 {
    if (a.sign() == Sign::Minus) != (b.sign() == Sign::Minus) {
        return -1;
    }
    if a.sign() == Sign::Minus {
        // two's complement distance of |a| and |b|
        let (x, y) = (
            (-a - 1u32).magnitude().clone(),
            (-b - 1u32).magnitude().clone(),
        );
        let bits = x.bits().max(y.bits());
        (0..bits).filter(|i| x.bit(*i) != y.bit(*i)).count() as i64
    } else {
        (a ^ b).magnitude().count_ones() as i64
    }
}

// ---- roots -----------------------------------------------------------------------------------

/// `mpz_root`: the truncated integer k-th root (negative only for odd k).
fn mpz_root(n: &BigInt, k: u64) -> BigInt {
    if n.sign() == Sign::Minus {
        -((-n).nth_root(k as u32))
    } else {
        n.nth_root(k as u32)
    }
}

/// `mpz_rootrem`: (root, n - root^k).
fn mpz_rootrem(n: &BigInt, k: u64) -> (BigInt, BigInt) {
    let r = mpz_root(n, k);
    let p = pow_ui(&r, k);
    (r, n - p)
}

fn pow_ui(base: &BigInt, e: u64) -> BigInt {
    let mut r = BigInt::one();
    let mut b = base.clone();
    let mut e = e;
    while e > 0 {
        if e & 1 == 1 {
            r *= &b;
        }
        e >>= 1;
        if e > 0 {
            b = &b * &b;
        }
    }
    r
}

/// `mpz_perfect_square_p`: true for 0 and 1 as well.
fn perfect_square(n: &BigInt) -> bool {
    if n.sign() == Sign::Minus {
        return false;
    }
    let r = mpz_root(n, 2);
    &r * &r == *n
}

/// `mpz_perfect_power_p`: `|n| = x^k` for some k > 1; a negative base needs
/// an odd k.
fn perfect_power(n: &BigInt) -> bool {
    if n.is_zero() || n.magnitude().is_one() {
        return true;
    }
    let neg = n.sign() == Sign::Minus;
    let mag = n.magnitude().clone();
    let bits = mag.bits();
    let mut k: u64 = 2;
    while k <= bits {
        if !(neg && k.is_multiple_of(2)) {
            let r = num_integer::Roots::nth_root(&mag, k as u32);
            if !r.is_one() && pow_biguint(&r, k) == mag {
                return true;
            }
        }
        k += 1;
    }
    false
}

fn pow_biguint(base: &BigUint, e: u64) -> BigUint {
    let mut r = BigUint::one();
    let mut b = base.clone();
    let mut e = e;
    while e > 0 {
        if e & 1 == 1 {
            r *= &b;
        }
        e >>= 1;
        if e > 0 {
            b = &b * &b;
        }
    }
    r
}

// ---- integer kernels not in num-bigint -------------------------------------------------------

/// `mpz_fac_ui(mpz_get_ui(n))`: the argument is read as one limb.
fn fac_ui(n: u64) -> BigInt {
    let mut r = BigInt::one();
    let mut i = 2u64;
    while i <= n {
        r *= i;
        i += 1;
    }
    r
}

/// `mpz_bin_ui`: `bin(n,k) = 0` when `k > n >= 0`, and
/// `(-1)^k * bin(-n+k-1, k)` for a negative n (bin_ui.c:337).
fn bin_ui(n: &BigInt, k: u64) -> BigInt {
    let (m, negate) = if n.sign() == Sign::Minus {
        // bin(n,k) = (-1)^k * bin(-n+k-1, k): ni = -n-1, so the top is ni+k
        (-n - 1u32 + k, k % 2 == 1)
    } else {
        if n < &BigInt::from(k) {
            return BigInt::zero();
        }
        (n.clone(), false)
    };
    // C(m, k) = C(m, m-k) when that is smaller
    let kk = match m.to_u64() {
        Some(mu) => k.min(mu - k),
        None => k,
    };
    let mut r = BigInt::one();
    for i in 0..kk {
        // exact at every step: C(m, i+1) = C(m, i) * (m-i) / (i+1)
        r = r * (&m - i) / (i + 1);
    }
    if negate { -r } else { r }
}

/// `mpz_gcdext`: (g, s, t) with `a*s + b*t = g`. GMP computes the smallest
/// cofactor for the operand with the larger magnitude and derives the other
/// from it (mpz/gcdext.c:49), so the pair matches even though any solution
/// is valid.
fn gcdext(a: &BigInt, b: &BigInt) -> (BigInt, BigInt, BigInt) {
    if b.is_zero() {
        // g = |a|, s = sgn(a), t = 0
        let s = match a.sign() {
            Sign::NoSign => BigInt::zero(),
            Sign::Plus => BigInt::one(),
            Sign::Minus => -BigInt::one(),
        };
        return (a.abs(), s, BigInt::zero());
    }
    if a.is_zero() {
        // g = |b|, s = 0, t = |b| / b
        let t = match b.sign() {
            Sign::Plus => BigInt::one(),
            Sign::Minus => -BigInt::one(),
            Sign::NoSign => BigInt::zero(),
        };
        return (b.abs(), BigInt::zero(), t);
    }
    // after the swap, `u` is the larger operand and gets the small cofactor
    let swapped = a.magnitude() < b.magnitude();
    let (u, v) = if swapped { (b, a) } else { (a, b) };
    let e = num_integer::Integer::extended_gcd(u, v);
    let g = e.gcd;
    let mut su = e.x; // coefficient of u
    // reduce it into (-|v|/2g, |v|/2g]
    let m = (v / &g).abs();
    if !m.is_zero() {
        let mut r = &su % &m;
        if r.sign() == Sign::Minus {
            r += &m;
        }
        if r > &m / 2u32 {
            r -= &m;
        }
        su = r;
    }
    // t = (g - s*u) / v, exact
    let tv = (&g - &su * u) / v;
    if swapped { (g, tv, su) } else { (g, su, tv) }
}

/// `mpz_invert`: the gcdext cofactor for `x`, made positive against `n`.
fn invert(a: &BigInt, m: &BigInt) -> Option<BigInt> {
    let (g, s, _t) = gcdext(a, m);
    if !g.is_one() {
        return None;
    }
    if s.sign() == Sign::Minus {
        Some(if m.sign() == Sign::Minus {
            &s - m
        } else {
            &s + m
        })
    } else {
        Some(s)
    }
}

/// `mpz_powm`.
fn powm(b: &BigInt, e: &BigInt, m: &BigInt) -> BigInt {
    if e.is_zero() {
        return if m.magnitude().is_one() {
            BigInt::zero()
        } else {
            BigInt::one()
        };
    }
    let mut base = mpz_mod(b, m);
    let mut r = BigInt::one();
    let bits = e.magnitude().bits();
    for i in 0..bits {
        if e.bit(i) {
            r = (&r * &base) % m.abs();
            r = mpz_mod(&r, m);
        }
        base = (&base * &base) % m.abs();
        base = mpz_mod(&base, m);
    }
    r
}

/// `mpz_nextprime`.
fn nextprime(n: &BigInt) -> BigInt {
    let two = BigInt::from(2u32);
    if *n < two {
        return two;
    }
    let mut p = n + 1u32;
    if p.is_even() {
        p += 1u32;
    }
    loop {
        if probab_prime_p(&p, 25) != 0 {
            return p;
        }
        p += 2u32;
    }
}

// ---- the GMP object --------------------------------------------------------------------------

pub struct GmpData {
    num: BigInt,
}

fn is_gmp(o: &ZObj) -> bool {
    // IS_GMP: the exact class, not a subclass
    o.ce()
        .builtin
        .is_some_and(|builtin| std::ptr::eq(builtin, &GMP))
}

fn gmp_create(_vm: &mut Vm, _ce: &Rc<ClassEntry>) -> Extra {
    Extra::Native(Box::new(GmpData {
        num: BigInt::zero(),
    }))
}

fn gmp_clone(o: &ZObj) -> Extra {
    o.native(|d: &mut GmpData| Extra::Native(Box::new(GmpData { num: d.num.clone() })))
        .unwrap_or(Extra::None)
}

fn gmp_num(o: &ZObj) -> BigInt {
    o.native(|d: &mut GmpData| d.num.clone())
        .unwrap_or_else(BigInt::zero)
}

fn set_gmp(o: &ZObj, n: BigInt) {
    o.native(|d: &mut GmpData| d.num = n);
}

fn new_gmp(vm: &mut Vm, n: BigInt) -> Zval {
    match vm.find_class(b"GMP") {
        Some(ce) => {
            let o = vm.instantiate_raw(&ce);
            set_gmp(&o, n);
            Zval::Obj(o)
        }
        None => Zval::Null,
    }
}

/// `gmp_strval`: decimal by default, no padding.
fn strval_str(n: &BigInt, base: i64) -> ZStr {
    ZStr::from(mpz_get_str(n, base))
}

// ---- argument parsing ------------------------------------------------------------------------

/// `convert_zstr_to_gmp`: PHP's 0x/0o/0b prefix shortcut, then `mpz_set_str`.
fn convert_zstr_to_gmp(vm: &mut Vm, s: &[u8], base: i64, arg_pos: u32) -> Option<BigInt> {
    match convert_zstr_quiet(s, base) {
        Some(n) => Some(n),
        None => {
            if arg_pos == 0 {
                vm.value_error("Number is not an integer string");
            } else {
                vm.arg_value_error(arg_pos as usize, "is not an integer string");
            }
            None
        }
    }
}

/// The parse half of `convert_zstr_to_gmp`, without the error. The unserialize
/// paths use it because they replace any pending ValueError with their own
/// "Could not unserialize number" exception.
fn convert_zstr_quiet(s: &[u8], base: i64) -> Option<BigInt> {
    let mut start = 0usize;
    while start < s.len() && is_space(s[start]) {
        start += 1;
    }
    let mut base = base;
    let mut skip_lead = false;
    let rest = &s[start..];
    if rest.len() >= 2 && rest[0] == b'0' {
        let c = rest[1];
        if (base == 0 || base == 16) && (c == b'x' || c == b'X') {
            base = 16;
            skip_lead = true;
        } else if (base == 0 || base == 8) && (c == b'o' || c == b'O') {
            base = 8;
            skip_lead = true;
        } else if (base == 0 || base == 2) && (c == b'b' || c == b'B') {
            base = 2;
            skip_lead = true;
        }
    }
    let body = if skip_lead { &rest[2..] } else { rest };
    mpz_set_str(body, base)
}

/// `ARG_USES_STRICT_TYPES()` as a builtin body sees it: the strictness of
/// the frame that called in (`frame_strict` on an internal frame).
fn caller_strict(vm: &Vm) -> bool {
    let n = vm.frames.len();
    if n >= 2 {
        vm.frames[n - 2]
            .oa
            .as_ref()
            .is_some_and(|oa| oa.strict_types)
    } else {
        false
    }
}

/// `gmp_parse_arg_into_mpz_ex(..., is_operator)`; `argno` is 1-based.
fn parse_into_mpz(vm: &mut Vm, v: &Zval, argno: u32, is_operator: bool) -> Option<BigInt> {
    match v.deref() {
        Zval::Obj(o) if is_gmp(&o) => Some(gmp_num(&o)),
        Zval::Obj(_) => None,
        Zval::Str(s) => {
            convert_zstr_to_gmp(vm, s.as_bytes(), 0, if is_operator { 0 } else { argno })
        }
        Zval::Long(l) => Some(BigInt::from(l)),
        ref other => {
            if caller_strict(vm) {
                return None;
            }
            if is_operator && matches!(other, Zval::Null | Zval::Undef) {
                return None;
            }
            if matches!(other, Zval::Null | Zval::Undef) {
                // parse_arg_long_weak -> null_arg_deprecated
                let fname = vm.current_function_name();
                let pname = vm.current_param_name(argno as usize);
                vm.deprecated(format!(
                    "{fname}(): Passing null to parameter #{argno}{pname} of type GMP|string|int is deprecated"
                ));
                if vm.exception.is_some() {
                    return None;
                }
                return Some(BigInt::zero());
            }
            match vm.parse_arg_long_weak(other) {
                Some(Some(l)) => Some(BigInt::from(l)),
                Some(None) => None,
                None => None,
            }
        }
    }
}

/// The GMP number parser handles declared `GMP|string|int` arguments.
fn checks_number_argument(param: &crate::func::ParamInfo) -> bool {
    use crate::types::{TypeClass, mask};
    param.ty.as_ref().is_some_and(|ty| {
        ty.mask == (mask::STRING | mask::LONG)
            && matches!(ty.classes.as_slice(), [TypeClass::Name(class)]
                if class.as_bytes().eq_ignore_ascii_case(GMP.name.as_bytes()))
    })
}

/// One `GMP|string|int` parameter (ZPP argument `i + 1`).
fn mpz_arg(vm: &mut Vm, args: &CallArgs, i: usize) -> Option<BigInt> {
    let v = arg(args, i);
    match parse_into_mpz(vm, &v, i as u32 + 1, false) {
        Some(n) => Some(n),
        None => {
            if vm.exception.is_none() {
                vm.arg_type_error(
                    i + 1,
                    &format!("must be of type GMP|string|int, {} given", v.value_name()),
                );
            }
            None
        }
    }
}

/// `Z_PARAM_LONG`: weak coercion of scalars (`parse_arg_long_slow`).
fn long_arg(vm: &mut Vm, args: &CallArgs, i: usize) -> Option<i64> {
    let v = arg(args, i);
    match v {
        Zval::Long(l) => Some(l),
        ref other => {
            if caller_strict(vm) {
                if vm.exception.is_none() {
                    vm.arg_type_error(
                        i + 1,
                        &format!("must be of type int, {} given", other.value_name()),
                    );
                }
                return None;
            }
            if matches!(other, Zval::Null | Zval::Undef) {
                let fname = vm.current_function_name();
                let pname = vm.current_param_name(i + 1);
                vm.deprecated(format!(
                    "{fname}(): Passing null to parameter #{}${} of type int is deprecated",
                    i + 1,
                    pname_plain(&pname)
                ));
                if vm.exception.is_some() {
                    return None;
                }
                return Some(0);
            }
            match vm.parse_arg_long_weak(other) {
                Some(Some(l)) => Some(l),
                _ => {
                    if vm.exception.is_none() {
                        vm.arg_type_error(
                            i + 1,
                            &format!("must be of type int, {} given", other.value_name()),
                        );
                    }
                    None
                }
            }
        }
    }
}

/// `" ($num)"` -> `"num"` for messages that spell out the name themselves.
fn pname_plain(p: &str) -> String {
    let t = p.trim();
    let t = t.strip_prefix("($").unwrap_or(t);
    t.strip_suffix(')').unwrap_or(t).to_string()
}

/// `Z_PARAM_BOOL` for gmp_setbit's `$value`.
fn bool_arg(vm: &mut Vm, args: &CallArgs, i: usize) -> Option<bool> {
    let v = arg(args, i);
    Some(match v {
        Zval::Bool(b) => b,
        Zval::Long(l) => l != 0,
        Zval::Double(d) => d != 0.0,
        Zval::Str(s) => !(s.is_empty() || s.as_bytes() == b"0"),
        Zval::Null | Zval::Undef => false,
        other => {
            if vm.exception.is_none() {
                vm.arg_type_error(
                    i + 1,
                    &format!("must be of type bool, {} given", other.value_name()),
                );
            }
            return None;
        }
    })
}

/// `gmp_is_bit_index_valid`.
fn bit_index(vm: &mut Vm, idx: i64, argno: usize) -> Option<u64> {
    if idx < 0 || (idx / 64) >= i32::MAX as i64 {
        vm.arg_value_error(argno, "must be between 0 and 2147483647 * 64");
        return None;
    }
    Some(idx as u64)
}

/// `GMP_ROUND_*` validation shared by gmp_div_q/qr/r.
fn rounding_mode(vm: &mut Vm, args: &CallArgs) -> Option<i64> {
    if !super::has_arg(args, 2) {
        return Some(0);
    }
    let r = long_arg(vm, args, 2)?;
    if r != 0 && r != 1 && r != 2 {
        vm.arg_value_error(
            3,
            "must be one of GMP_ROUND_ZERO, GMP_ROUND_PLUSINF, or GMP_ROUND_MINUSINF",
        );
        return None;
    }
    Some(r)
}

/// Division by b, with the rounding mode (`mpz_tdiv/cdiv/fdiv`).
fn div_round(a: &BigInt, b: &BigInt, mode: i64) -> (BigInt, BigInt) {
    match mode {
        1 => cdiv_qr(a, b),
        2 => fdiv_qr(a, b),
        _ => tdiv_qr(a, b),
    }
}

/// `gmp_import_export_validate`: (order, endian) or a ValueError.
fn import_export_flags(vm: &mut Vm, size: i64, options: i64) -> Option<(i32, i32)> {
    if size < 1 {
        vm.arg_value_error(2, "must be greater than or equal to 1");
        return None;
    }
    let order = match options & 3 {
        2 => -1, // GMP_LSW_FIRST
        1 | 0 => 1,
        _ => {
            vm.arg_value_error(3, "cannot use multiple word order options");
            return None;
        }
    };
    let endian = match options & (4 | 8 | 16) {
        4 => -1, // GMP_LITTLE_ENDIAN
        8 => 1,  // GMP_BIG_ENDIAN
        16 | 0 => 0,
        _ => {
            vm.arg_value_error(3, "cannot use multiple endian options");
            return None;
        }
    };
    Some((order, endian))
}

// ---- functions -------------------------------------------------------------------------------

macro_rules! binop_fn {
    ($name:ident, $body:expr) => {
        fn $name(vm: &mut Vm, args: &mut CallArgs) -> Zval {
            let Some(a) = mpz_arg(vm, args, 0) else {
                return Zval::Null;
            };
            let Some(b) = mpz_arg(vm, args, 1) else {
                return Zval::Null;
            };
            let f: fn(&BigInt, &BigInt) -> BigInt = $body;
            new_gmp(vm, f(&a, &b))
        }
    };
}

fn gmp_add(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(a) = mpz_arg(vm, args, 0) else {
        return Zval::Null;
    };
    let Some(b) = mpz_arg(vm, args, 1) else {
        return Zval::Null;
    };
    new_gmp(vm, a + b)
}
binop_fn!(gmp_sub, |a, b| a - b);
binop_fn!(gmp_mul, |a, b| a * b);
binop_fn!(gmp_and, |a, b| a & b);
binop_fn!(gmp_or, |a, b| a | b);
binop_fn!(gmp_xor, |a, b| a ^ b);
binop_fn!(gmp_gcd, |a, b| gcd(a, b));
binop_fn!(gmp_lcm, |a, b| {
    if a.is_zero() || b.is_zero() {
        BigInt::zero()
    } else {
        (a / gcd(a, b) * b).abs()
    }
});

fn gcd(a: &BigInt, b: &BigInt) -> BigInt {
    num_integer::Integer::gcd(a, b)
}

fn gmp_neg(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(a) = mpz_arg(vm, args, 0) else {
        return Zval::Null;
    };
    new_gmp(vm, -a)
}
fn gmp_abs(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(a) = mpz_arg(vm, args, 0) else {
        return Zval::Null;
    };
    new_gmp(vm, a.abs())
}
fn gmp_com(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(a) = mpz_arg(vm, args, 0) else {
        return Zval::Null;
    };
    new_gmp(vm, -a - 1u32)
}
fn gmp_nextprime(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(a) = mpz_arg(vm, args, 0) else {
        return Zval::Null;
    };
    new_gmp(vm, nextprime(&a))
}

fn gmp_intval(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(a) = mpz_arg(vm, args, 0) else {
        return Zval::Null;
    };
    Zval::Long(mpz_get_si(&a))
}

fn gmp_sign(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(a) = mpz_arg(vm, args, 0) else {
        return Zval::Null;
    };
    Zval::Long(match a.sign() {
        Sign::Minus => -1,
        Sign::NoSign => 0,
        Sign::Plus => 1,
    })
}

fn gmp_cmp(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(a) = mpz_arg(vm, args, 0) else {
        return Zval::Null;
    };
    let Some(b) = mpz_arg(vm, args, 1) else {
        return Zval::Null;
    };
    Zval::Long(match a.cmp(&b) {
        std::cmp::Ordering::Less => -1,
        std::cmp::Ordering::Equal => 0,
        std::cmp::Ordering::Greater => 1,
    })
}

fn gmp_strval(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(a) = mpz_arg(vm, args, 0) else {
        return Zval::Null;
    };
    let base = if super::has_arg(args, 1) {
        match long_arg(vm, args, 1) {
            Some(b) => b,
            None => return Zval::Null,
        }
    } else {
        10
    };
    if (base < 2 && base > -2) || !(-36..=62).contains(&base) {
        vm.arg_value_error(2, "must be between 2 and 62, or -2 and -36");
        return Zval::Null;
    }
    Zval::Str(strval_str(&a, base))
}

fn gmp_init(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let v = arg(args, 0);
    let mut arg_str: Option<ZStr> = None;
    let mut arg_l: i64 = 0;
    match v {
        Zval::Str(s) => arg_str = Some(s),
        Zval::Long(l) => arg_l = l,
        ref other => {
            // Z_PARAM_STR_OR_LONG: strict types reject outright; weak tries
            // long first, then string (so a stringable object works)
            let ok = if caller_strict(vm) {
                false
            } else if let Some(Some(l)) = vm.parse_arg_long_weak(other) {
                arg_l = l;
                true
            } else if matches!(other, Zval::Null | Zval::Undef) {
                let fname = vm.current_function_name();
                let pname = pname_plain(&vm.current_param_name(1));
                vm.deprecated(format!(
                    "{fname}(): Passing null to parameter #1 (${pname}) of type string|int is deprecated"
                ));
                if vm.exception.is_some() {
                    return Zval::Null;
                }
                arg_l = 0;
                true
            } else if let Zval::Obj(o) = other {
                if o.ce().magic.tostring.is_some() || crate::builtins::classes::has_string_cast(o) {
                    match vm.object_to_string(&o.clone()) {
                        Some(s) => {
                            arg_str = Some(s);
                            true
                        }
                        None => false,
                    }
                } else {
                    false
                }
            } else {
                false
            };
            if !ok {
                if vm.exception.is_none() {
                    vm.arg_type_error(
                        1,
                        &format!("must be of type string|int, {} given", other.value_name()),
                    );
                }
                return Zval::Null;
            }
        }
    }
    let base = if super::has_arg(args, 1) {
        match long_arg(vm, args, 1) {
            Some(b) => b,
            None => return Zval::Null,
        }
    } else {
        0
    };
    if !verify_base(vm, base, 2) {
        return Zval::Null;
    }
    let n = match arg_str {
        Some(s) => match convert_zstr_to_gmp(vm, s.as_bytes(), base, 1) {
            Some(n) => n,
            None => return Zval::Null,
        },
        None => BigInt::from(arg_l),
    };
    new_gmp(vm, n)
}

fn verify_base(vm: &mut Vm, base: i64, argno: usize) -> bool {
    if base != 0 && !(2..=62).contains(&base) {
        vm.arg_value_error(argno, "must be 0 or between 2 and 62");
        return false;
    }
    true
}

fn gmp_div_qr(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(a) = mpz_arg(vm, args, 0) else {
        return Zval::Null;
    };
    let Some(b) = mpz_arg(vm, args, 1) else {
        return Zval::Null;
    };
    if b.is_zero() {
        vm.arg_error("DivisionByZeroError", 2, "Division by zero");
        return Zval::Null;
    }
    let Some(mode) = rounding_mode(vm, args) else {
        return Zval::Null;
    };
    let (q, r) = div_round(&a, &b, mode);
    let q = new_gmp(vm, q);
    let r = new_gmp(vm, r);
    let mut out = ZArray::new();
    out.push(q);
    out.push(r);
    Zval::arr(out)
}

/// `mpz_div_q`: quotient rounded toward -inf.
fn gmp_div_q(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(a) = mpz_arg(vm, args, 0) else {
        return Zval::Null;
    };
    let Some(b) = mpz_arg(vm, args, 1) else {
        return Zval::Null;
    };
    if b.is_zero() {
        vm.arg_error("DivisionByZeroError", 2, "Division by zero");
        return Zval::Null;
    }
    let Some(mode) = rounding_mode(vm, args) else {
        return Zval::Null;
    };
    let q = match mode {
        1 => cdiv_qr(&a, &b).0,
        2 => fdiv_qr(&a, &b).0,
        _ => &a / &b,
    };
    new_gmp(vm, q)
}

fn gmp_div_r(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(a) = mpz_arg(vm, args, 0) else {
        return Zval::Null;
    };
    let Some(b) = mpz_arg(vm, args, 1) else {
        return Zval::Null;
    };
    if b.is_zero() {
        vm.arg_error("DivisionByZeroError", 2, "Division by zero");
        return Zval::Null;
    }
    let Some(mode) = rounding_mode(vm, args) else {
        return Zval::Null;
    };
    let r = match mode {
        1 => cdiv_qr(&a, &b).1,
        2 => fdiv_qr(&a, &b).1,
        _ => a % b,
    };
    new_gmp(vm, r)
}

fn gmp_mod(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(a) = mpz_arg(vm, args, 0) else {
        return Zval::Null;
    };
    let Some(b) = mpz_arg(vm, args, 1) else {
        return Zval::Null;
    };
    if b.is_zero() {
        vm.arg_error("DivisionByZeroError", 2, "Modulo by zero");
        return Zval::Null;
    }
    new_gmp(vm, mpz_mod(&a, &b))
}

fn gmp_divexact(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(a) = mpz_arg(vm, args, 0) else {
        return Zval::Null;
    };
    let Some(b) = mpz_arg(vm, args, 1) else {
        return Zval::Null;
    };
    if b.is_zero() {
        vm.arg_error("DivisionByZeroError", 2, "Division by zero");
        return Zval::Null;
    }
    // mpz_divexact: the truncated quotient
    new_gmp(vm, a / b)
}

fn gmp_fact(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(a) = mpz_arg(vm, args, 0) else {
        return Zval::Null;
    };
    if a.sign() == Sign::Minus {
        vm.arg_value_error(1, "must be greater than or equal to 0");
        return Zval::Null;
    }
    // mpz_fac_ui reads the argument as one limb
    new_gmp(vm, fac_ui(mpz_get_ui(&a)))
}

fn gmp_binomial(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(n) = mpz_arg(vm, args, 0) else {
        return Zval::Null;
    };
    let Some(k) = long_arg(vm, args, 1) else {
        return Zval::Null;
    };
    if k < 0 {
        vm.arg_value_error(2, "must be greater than or equal to 0");
        return Zval::Null;
    }
    new_gmp(vm, bin_ui(&n, k as u64))
}

fn gmp_sqrt(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(a) = mpz_arg(vm, args, 0) else {
        return Zval::Null;
    };
    if a.sign() == Sign::Minus {
        vm.arg_value_error(1, "must be greater than or equal to 0");
        return Zval::Null;
    }
    new_gmp(vm, mpz_root(&a, 2))
}

fn gmp_sqrtrem(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(a) = mpz_arg(vm, args, 0) else {
        return Zval::Null;
    };
    if a.sign() == Sign::Minus {
        vm.arg_value_error(1, "must be greater than or equal to 0");
        return Zval::Null;
    }
    let (r, rem) = mpz_rootrem(&a, 2);
    two_gmps(vm, r, rem)
}

fn two_gmps(vm: &mut Vm, a: BigInt, b: BigInt) -> Zval {
    let a = new_gmp(vm, a);
    let b = new_gmp(vm, b);
    let mut out = ZArray::new();
    out.push(a);
    out.push(b);
    Zval::arr(out)
}

fn gmp_root(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(a) = mpz_arg(vm, args, 0) else {
        return Zval::Null;
    };
    let Some(nth) = long_arg(vm, args, 1) else {
        return Zval::Null;
    };
    if nth <= 0 {
        vm.arg_value_error(2, "must be greater than 0");
        return Zval::Null;
    }
    if nth % 2 == 0 && a.sign() == Sign::Minus {
        vm.arg_value_error(2, "must be odd if argument #1 ($a) is negative");
        return Zval::Null;
    }
    new_gmp(vm, mpz_root(&a, nth as u64))
}

fn gmp_rootrem(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(a) = mpz_arg(vm, args, 0) else {
        return Zval::Null;
    };
    let Some(nth) = long_arg(vm, args, 1) else {
        return Zval::Null;
    };
    if nth <= 0 {
        vm.arg_value_error(2, "must be greater than or equal to 1");
        return Zval::Null;
    }
    if nth % 2 == 0 && a.sign() == Sign::Minus {
        vm.arg_value_error(2, "must be odd if argument #1 ($a) is negative");
        return Zval::Null;
    }
    let (r, rem) = mpz_rootrem(&a, nth as u64);
    two_gmps(vm, r, rem)
}

fn gmp_pow(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(a) = mpz_arg(vm, args, 0) else {
        return Zval::Null;
    };
    let Some(e) = long_arg(vm, args, 1) else {
        return Zval::Null;
    };
    if e < 0 {
        vm.arg_value_error(2, "must be greater than or equal to 0");
        return Zval::Null;
    }
    new_gmp(vm, pow_ui(&a, e as u64))
}

fn gmp_powm(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(b) = mpz_arg(vm, args, 0) else {
        return Zval::Null;
    };
    let Some(e) = mpz_arg(vm, args, 1) else {
        return Zval::Null;
    };
    let Some(m) = mpz_arg(vm, args, 2) else {
        return Zval::Null;
    };
    if e.sign() == Sign::Minus {
        vm.arg_value_error(2, "must be greater than or equal to 0");
        return Zval::Null;
    }
    if m.is_zero() {
        vm.throw_error("DivisionByZeroError", "Modulo by zero");
        return Zval::Null;
    }
    new_gmp(vm, powm(&b, &e, &m))
}

fn gmp_perfect_square(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(a) = mpz_arg(vm, args, 0) else {
        return Zval::Null;
    };
    Zval::Bool(perfect_square(&a))
}

fn gmp_perfect_power(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(a) = mpz_arg(vm, args, 0) else {
        return Zval::Null;
    };
    Zval::Bool(perfect_power(&a))
}

fn gmp_prob_prime(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(a) = mpz_arg(vm, args, 0) else {
        return Zval::Null;
    };
    let reps = if super::has_arg(args, 1) {
        match long_arg(vm, args, 1) {
            Some(r) => r,
            None => return Zval::Null,
        }
    } else {
        10
    };
    Zval::Long(probab_prime_p(&a, reps))
}

fn gmp_gcdext(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(a) = mpz_arg(vm, args, 0) else {
        return Zval::Null;
    };
    let Some(b) = mpz_arg(vm, args, 1) else {
        return Zval::Null;
    };
    let (g, s, t) = gcdext(&a, &b);
    let g = new_gmp(vm, g);
    let s = new_gmp(vm, s);
    let t = new_gmp(vm, t);
    let mut out = ZArray::new();
    out.set(Key::from("g"), g);
    out.set(Key::from("s"), s);
    out.set(Key::from("t"), t);
    Zval::arr(out)
}

fn gmp_invert(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(a) = mpz_arg(vm, args, 0) else {
        return Zval::Null;
    };
    let Some(m) = mpz_arg(vm, args, 1) else {
        return Zval::Null;
    };
    if m.is_zero() {
        vm.throw_error("DivisionByZeroError", "Division by zero");
        return Zval::Null;
    }
    match invert(&a, &m) {
        Some(r) => new_gmp(vm, r),
        None => Zval::Bool(false),
    }
}

fn gmp_jacobi(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    symbol(vm, args)
}
fn gmp_legendre(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    symbol(vm, args)
}
fn gmp_kronecker(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    symbol(vm, args)
}
fn symbol(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(a) = mpz_arg(vm, args, 0) else {
        return Zval::Null;
    };
    let Some(b) = mpz_arg(vm, args, 1) else {
        return Zval::Null;
    };
    Zval::Long(jacobi(&a, &b) as i64)
}

fn gmp_hamdist(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(a) = mpz_arg(vm, args, 0) else {
        return Zval::Null;
    };
    let Some(b) = mpz_arg(vm, args, 1) else {
        return Zval::Null;
    };
    Zval::Long(mpz_hamdist(&a, &b))
}

fn gmp_popcount(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(a) = mpz_arg(vm, args, 0) else {
        return Zval::Null;
    };
    Zval::Long(mpz_popcount(&a))
}

fn gmp_scan0(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(a) = mpz_arg(vm, args, 0) else {
        return Zval::Null;
    };
    let Some(s) = long_arg(vm, args, 1) else {
        return Zval::Null;
    };
    let Some(s) = bit_index(vm, s, 2) else {
        return Zval::Null;
    };
    Zval::Long(scan0(&a, s))
}

fn gmp_scan1(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(a) = mpz_arg(vm, args, 0) else {
        return Zval::Null;
    };
    let Some(s) = long_arg(vm, args, 1) else {
        return Zval::Null;
    };
    let Some(s) = bit_index(vm, s, 2) else {
        return Zval::Null;
    };
    Zval::Long(scan1(&a, s))
}

fn gmp_testbit(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(a) = mpz_arg(vm, args, 0) else {
        return Zval::Null;
    };
    let Some(s) = long_arg(vm, args, 1) else {
        return Zval::Null;
    };
    let Some(s) = bit_index(vm, s, 2) else {
        return Zval::Null;
    };
    Zval::Bool(a.bit(s))
}

/// `gmp_setbit`/`gmp_clrbit`: the first parameter is a bare `GMP`.
fn bit_store(vm: &mut Vm, args: &mut CallArgs, set: bool) -> Zval {
    let v = arg(args, 0);
    let o = match &v {
        Zval::Obj(o) if is_gmp(o) => o.clone(),
        other => {
            vm.arg_type_error(
                1,
                &format!("must be of type GMP, {} given", other.value_name()),
            );
            return Zval::Null;
        }
    };
    let Some(idx) = long_arg(vm, args, 1) else {
        return Zval::Null;
    };
    let Some(idx) = bit_index(vm, idx, 2) else {
        return Zval::Null;
    };
    let mut n = gmp_num(&o);
    n.set_bit(idx, set);
    set_gmp(&o, n);
    Zval::Null
}

fn gmp_setbit(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let set = if super::has_arg(args, 2) {
        match bool_arg(vm, args, 2) {
            Some(b) => b,
            None => return Zval::Null,
        }
    } else {
        true
    };
    bit_store(vm, args, set)
}

fn gmp_clrbit(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    bit_store(vm, args, false)
}

fn gmp_import(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let data = match arg(args, 0) {
        Zval::Str(s) => s,
        other => {
            vm.arg_type_error(
                1,
                &format!("must be of type string, {} given", other.value_name()),
            );
            return Zval::Null;
        }
    };
    let size = if super::has_arg(args, 1) {
        match long_arg(vm, args, 1) {
            Some(s) => s,
            None => return Zval::Null,
        }
    } else {
        1
    };
    let flags = if super::has_arg(args, 2) {
        match long_arg(vm, args, 2) {
            Some(f) => f,
            None => return Zval::Null,
        }
    } else {
        1 | 16
    };
    let Some((order, endian)) = import_export_flags(vm, size, flags) else {
        return Zval::Null;
    };
    let size = size as usize;
    if data.len() % size != 0 {
        vm.arg_value_error(1, "must be a multiple of argument #2 ($word_size)");
        return Zval::Null;
    }
    let n = mpz_import(data.as_bytes(), data.len() / size, order, size, endian);
    new_gmp(vm, n)
}

fn gmp_export(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(n) = mpz_arg(vm, args, 0) else {
        return Zval::Null;
    };
    let size = if super::has_arg(args, 1) {
        match long_arg(vm, args, 1) {
            Some(s) => s,
            None => return Zval::Null,
        }
    } else {
        1
    };
    let flags = if super::has_arg(args, 2) {
        match long_arg(vm, args, 2) {
            Some(f) => f,
            None => return Zval::Null,
        }
    } else {
        1 | 16
    };
    let Some((order, endian)) = import_export_flags(vm, size, flags) else {
        return Zval::Null;
    };
    if n.is_zero() {
        return Zval::Str(ZStr::empty());
    }
    let size_in_base_2 = sizeinbase2(&n);
    if size > i64::MAX / 4 || size_in_base_2 > usize::MAX - size as usize * 8 + 1 {
        vm.arg_value_error(2, "is too large for argument #1 ($num)");
        return Zval::Null;
    }
    let size = size as usize;
    let bits_per_word = size * 8;
    let count = size_in_base_2.div_ceil(bits_per_word);
    Zval::Str(ZStr::from(mpz_export(&n, count, order, size, endian)))
}

fn random_state<'a>(vm: &'a mut Vm<'_>) -> &'a mut RandState {
    vm.ext.gmp_rand.get_or_insert_with(RandState::default)
}

fn gmp_random_seed(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(seed) = mpz_arg(vm, args, 0) else {
        return Zval::Null;
    };
    *random_state(vm) = RandState::from_seed(&seed);
    Zval::Null
}

fn gmp_random_bits(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(bits) = long_arg(vm, args, 0) else {
        return Zval::Null;
    };
    let maxbits = i32::MAX as i64;
    if bits <= 0 || bits > maxbits {
        vm.arg_value_error(1, &format!("must be between 1 and {maxbits}"));
        return Zval::Null;
    }
    let n = random_state(vm).rand_bits(bits as usize);
    new_gmp(vm, n)
}

fn gmp_random_range(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(min) = mpz_arg(vm, args, 0) else {
        return Zval::Null;
    };
    let Some(max) = mpz_arg(vm, args, 1) else {
        return Zval::Null;
    };
    if max <= min {
        vm.arg_value_error(1, "must be less than argument #2 ($maximum)");
        return Zval::Null;
    }
    let range = &max - &min + 1u32;
    let r = random_state(vm).urandomm(&range);
    new_gmp(vm, r + min)
}

// ---- the GMP object handlers ----------------------------------------------------------------

fn cast_number(_: &mut Vm, o: &ZObj, want: NumWant) -> Option<Zval> {
    Some(match want {
        NumWant::Long => Zval::Long(mpz_get_si(&gmp_num(o))),
        NumWant::Double => Zval::Double(mpz_get_d(&gmp_num(o))),
        NumWant::Number => {
            let n = gmp_num(o);
            if fits_si(&n) {
                Zval::Long(mpz_get_si(&n))
            } else {
                Zval::Double(mpz_get_d(&n))
            }
        }
        NumWant::Bool => Zval::Bool(!gmp_num(o).is_zero()),
    })
}

fn cast_bool(o: &ZObj) -> bool {
    o.native(|d: &mut GmpData| !d.num.is_zero()).unwrap_or(true)
}

fn cast_string(o: &ZObj) -> ZStr {
    strval_str(&gmp_num(o), 10)
}

/// `gmp_get_debug_info`: the object's properties plus "num".
fn debug_info(vm: &mut Vm, o: &ZObj) -> ZArray {
    let mut props = vm.object_std_props(o, true);
    props.set(Key::from("num"), Zval::Str(cast_string(o)));
    props
}

/// `gmp_compare`: UNCOMPARABLE (1) + TypeError on a bad operand.
fn compare(vm: &mut Vm, a: &Zval, b: &Zval) -> Option<i32> {
    let Some(x) = parse_into_mpz(vm, a, 1, true) else {
        if vm.exception.is_none() {
            vm.type_error(format!(
                "Number must be of type GMP|string|int, {} given",
                a.deref().value_name()
            ));
        }
        return Some(1);
    };
    let Some(y) = parse_into_mpz(vm, b, 2, true) else {
        if vm.exception.is_none() {
            vm.type_error(format!(
                "Number must be of type GMP|string|int, {} given",
                b.deref().value_name()
            ));
        }
        return Some(1);
    };
    Some(match x.cmp(&y) {
        std::cmp::Ordering::Less => -1,
        std::cmp::Ordering::Equal => 0,
        std::cmp::Ordering::Greater => 1,
    })
}

/// `gmp_do_operation` (binop + shift + bitwise helpers).
fn do_operation(vm: &mut Vm, code: crate::opcode::Opcode, a: &Zval, b: &Zval) -> Option<Zval> {
    use crate::opcode::Opcode;
    let handled = matches!(
        code,
        Opcode::Add
            | Opcode::Sub
            | Opcode::Mul
            | Opcode::Div
            | Opcode::Mod
            | Opcode::Pow
            | Opcode::Sl
            | Opcode::Sr
            | Opcode::BwOr
            | Opcode::BwAnd
            | Opcode::BwXor
    );
    if !handled {
        return None;
    }
    match code {
        Opcode::Pow | Opcode::Sl | Opcode::Sr => shift_op(vm, code, a, b),
        _ => binop_helper(vm, code, a, b),
    }
}

/// `binop_operator_helper`.
fn binop_helper(vm: &mut Vm, code: crate::opcode::Opcode, a: &Zval, b: &Zval) -> Option<Zval> {
    use crate::opcode::Opcode;
    let x = match parse_into_mpz(vm, a, 1, true) {
        Some(x) => x,
        None => {
            if vm.exception.is_none() {
                vm.type_error(format!(
                    "Number must be of type GMP|string|int, {} given",
                    a.deref().value_name()
                ));
            }
            return None;
        }
    };
    let y = match parse_into_mpz(vm, b, 2, true) {
        Some(y) => y,
        None => {
            if vm.exception.is_none() {
                vm.type_error(format!(
                    "Number must be of type GMP|string|int, {} given",
                    b.deref().value_name()
                ));
            }
            return None;
        }
    };
    if matches!(code, Opcode::Div | Opcode::Mod) && y.is_zero() {
        vm.throw_error(
            "DivisionByZeroError",
            if code == Opcode::Div {
                "Division by zero"
            } else {
                "Modulo by zero"
            },
        );
        return None;
    }
    let r = match code {
        Opcode::Add => x + y,
        Opcode::Sub => x - y,
        Opcode::Mul => x * y,
        Opcode::Div => x / y,
        Opcode::Mod => mpz_mod(&x, &y),
        Opcode::BwOr => x | y,
        Opcode::BwAnd => x & y,
        Opcode::BwXor => x ^ y,
        _ => return None,
    };
    Some(new_gmp(vm, r))
}

/// `shift_operator_helper`: the second operand is a plain integer.
fn shift_op(vm: &mut Vm, code: crate::opcode::Opcode, a: &Zval, b: &Zval) -> Option<Zval> {
    use crate::opcode::Opcode;
    let name = match code {
        Opcode::Pow => "**",
        Opcode::Sl => "<<",
        _ => ">>",
    };
    let bv = b.deref();
    let shift: i64 = match &bv {
        Zval::Long(l) => *l,
        Zval::Obj(o) if is_gmp(o) => mpz_get_si(&gmp_num(o)),
        Zval::Double(d) => {
            // shift_operator_helper uses zval_get_long(), whose is_strict is
            // false, so an inexact float converts silently
            let l = vm.dval_to_lval(*d);
            if vm.exception.is_some() {
                return None;
            }
            l
        }
        Zval::Str(s) => match crate::vm::ops::is_numeric_str(s, false) {
            Some(crate::vm::ops::NumInfo {
                num: crate::vm::ops::Num::Long(l),
                ..
            }) => l,
            _ => {
                vm.value_error("Number is not an integer string");
                return None;
            }
        },
        other => {
            vm.type_error(format!(
                "Unsupported operand types: {} {} {}",
                crate::vm::ops::binop_type_name(a),
                name,
                crate::vm::ops::binop_type_name(other)
            ));
            return None;
        }
    };
    if shift < 0 {
        vm.value_error(if code == Opcode::Pow {
            "Exponent must be greater than or equal to 0"
        } else {
            "Shift must be greater than or equal to 0"
        });
        return None;
    }
    let x = match parse_into_mpz(vm, a, 1, true) {
        Some(x) => x,
        None => {
            if vm.exception.is_none() {
                vm.type_error(format!(
                    "Unsupported operand types: {} {} {}",
                    crate::vm::ops::binop_type_name(a),
                    name,
                    crate::vm::ops::binop_type_name(b)
                ));
            }
            return None;
        }
    };
    let r = match code {
        Opcode::Pow => pow_ui(&x, shift as u64),
        Opcode::Sl => x << shift as u64,
        // mpz_fdiv_q_2exp: arithmetic shift, flooring
        _ => x >> shift as u64,
    };
    Some(new_gmp(vm, r))
}

/// `gmp_do_operation_ex(BW_NOT, ...)`.
fn bw_not(vm: &mut Vm, o: &ZObj) -> Zval {
    new_gmp(vm, -gmp_num(o) - 1u32)
}

/// `GMP::__serialize`: index 0 is the base-16 value, index 1 the properties.
fn gmp_serialize_method(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(this) = vm.this() else {
        return Zval::Null;
    };
    let mut a = ZArray::new();
    a.push(Zval::Str(strval_str(&gmp_num(&this), 16)));
    let props = crate::builtins::serialize::object_props(&this);
    if !props.is_empty() {
        // proptable_to_symtable(ht, always_duplicate=1): one numeric
        // string key turns every numeric key into its integer form
        let convert = props
            .iter()
            .any(|(k, _)| matches!(k, Key::Str(s) if Key::from_bytes(s.as_bytes()) != *k));
        let mut sym = ZArray::new();
        for (k, v) in props {
            let k = if convert {
                match &k {
                    Key::Str(s) => Key::from_bytes(s.as_bytes()),
                    Key::Int(i) => Key::Int(*i),
                }
            } else {
                k
            };
            sym.set(k, v);
        }
        a.push(Zval::arr(sym));
    }
    Zval::arr(a)
}

/// `GMP::__unserialize`.
fn gmp_unserialize_method(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let arr = match arg(args, 0) {
        Zval::Arr(a) => a,
        other => {
            vm.arg_type_error(
                1,
                &format!("must be of type array, {} given", other.value_name()),
            );
            return Zval::Null;
        }
    };
    let Some(this) = vm.this() else {
        return Zval::Null;
    };
    let num = arr.query_int(0, Zval::deref);
    let Some(Zval::Str(s)) = num else {
        vm.throw_error("Exception", "Could not unserialize number");
        return Zval::Null;
    };
    match convert_zstr_quiet(s.as_bytes(), 16) {
        Some(n) => set_gmp(&this, n),
        None => {
            vm.throw_error("Exception", "Could not unserialize number");
            return Zval::Null;
        }
    }
    if let Some(p) = arr.get_int(1) {
        match p.deref() {
            Zval::Arr(props) => {
                // object_properties_load: undeclared keys are dynamic
                load_props_checked(vm, &this, &props);
            }
            _ => {
                vm.throw_error("Exception", "Could not unserialize properties");
                return Zval::Null;
            }
        }
    }
    Zval::Null
}

fn load_props(o: &ZObj, props: &ArrayHandle) {
    let mut d = o.dyn_props.borrow_mut();
    let slot = d.get_or_insert_with(|| BoxArray::new(ZArray::new()));
    for (k, v) in props.iter() {
        slot.set(k.clone(), v.clone());
    }
}

/// `object_properties_load` preserves integer keys and uses their decimal
/// spelling in dynamic-property diagnostics.
fn load_props_checked(vm: &mut Vm, o: &ZObj, props: &ArrayHandle) {
    let items: Vec<_> = props
        .iter()
        .map(|(key, value)| {
            let name = match &*key {
                Key::Int(i) => ZStr::from(i.to_string()),
                Key::Str(s) => s.clone(),
            };
            (key.clone(), name, value.clone())
        })
        .collect();
    for (key, name, value) in items {
        if vm.check_dynamic_creation_unser(o, name.as_bytes()) != Some(true) {
            return;
        }
        let mut d = o.dyn_props.borrow_mut();
        let slot = d.get_or_insert_with(|| BoxArray::new(ZArray::new()));
        slot.set(key, value);
    }
}

fn gmp_construct(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(this) = vm.this() else {
        return Zval::Null;
    };
    let v = arg(args, 0);
    let mut arg_str: Option<ZStr> = None;
    let mut arg_l: i64 = 0;
    match v {
        Zval::Str(s) => arg_str = Some(s),
        Zval::Long(l) => arg_l = l,
        ref other => {
            let ok = if caller_strict(vm) {
                false
            } else if let Some(Some(l)) = vm.parse_arg_long_weak(other) {
                arg_l = l;
                true
            } else if matches!(other, Zval::Null | Zval::Undef) {
                let fname = vm.current_function_name();
                let pname = pname_plain(&vm.current_param_name(1));
                vm.deprecated(format!(
                    "{fname}(): Passing null to parameter #1 (${pname}) of type string|int is deprecated"
                ));
                if vm.exception.is_some() {
                    return Zval::Null;
                }
                true
            } else if let Zval::Obj(o) = other {
                if o.ce().magic.tostring.is_some() || crate::builtins::classes::has_string_cast(o) {
                    match vm.object_to_string(&o.clone()) {
                        Some(s) => {
                            arg_str = Some(s);
                            true
                        }
                        None => false,
                    }
                } else {
                    false
                }
            } else {
                false
            };
            if !ok {
                if vm.exception.is_none() {
                    vm.arg_type_error(
                        1,
                        &format!("must be of type string|int, {} given", other.value_name()),
                    );
                }
                return Zval::Null;
            }
        }
    }
    let base = if super::has_arg(args, 1) {
        match long_arg(vm, args, 1) {
            Some(b) => b,
            None => return Zval::Null,
        }
    } else {
        0
    };
    if !verify_base(vm, base, 2) {
        return Zval::Null;
    }
    let n = match arg_str {
        Some(s) => match convert_zstr_to_gmp(vm, s.as_bytes(), base, 1) {
            Some(n) => n,
            None => return Zval::Null,
        },
        None => BigInt::from(arg_l),
    };
    set_gmp(&this, n);
    Zval::Null
}

/// `gmp_serialize`: the decimal value then the property array, both through
/// the caller's var_hash.
fn c_serialize(vm: &mut Vm, o: &ZObj) -> Vec<u8> {
    let num = Zval::Str(strval_str(&gmp_num(o), 10));
    let mut props = ZArray::new();
    for (k, v) in crate::builtins::serialize::object_props(o) {
        props.set(k, v);
    }
    let mut buf = Vec::new();
    crate::builtins::serialize::ser_value(vm, &mut buf, &num);
    crate::builtins::serialize::ser_value(vm, &mut buf, &Zval::arr(props));
    buf
}

/// `gmp_unserialize`: true on success.
fn c_unserialize(vm: &mut Vm, o: &ZObj, buf: &[u8]) -> bool {
    use crate::builtins::serialize::SeqUnser;
    let mut u = SeqUnser::new(vm, buf);
    let num = u.value(vm);
    match num {
        Some(Zval::Str(s)) => match convert_zstr_quiet(s.as_bytes(), 10) {
            Some(n) => set_gmp(o, n),
            None => {
                vm.throw_error("Exception", "Could not unserialize number");
                u.finish(vm);
                return false;
            }
        },
        _ => {
            vm.throw_error("Exception", "Could not unserialize number");
            u.finish(vm);
            return false;
        }
    }
    let props = u.value(vm);
    match props {
        Some(Zval::Arr(a)) => {
            if !a.is_empty() {
                load_props(o, &a);
            }
        }
        _ => {
            vm.throw_error("Exception", "Could not unserialize properties");
            u.finish(vm);
            return false;
        }
    }
    u.finish(vm);
    true
}

static OBJECT_HANDLERS: ObjectHandlers = ObjectHandlers {
    cast_number: Some(cast_number),
    cast_bool: Some(cast_bool),
    cast_string: Some(cast_string),
    operation: Some(do_operation),
    bitwise_not: Some(bw_not),
    compare: Some(compare),
    debug_info: Some(debug_info),
    clone: Some(gmp_clone),
    serialize: Some(c_serialize),
    unserialize: Some(c_unserialize),
    ..ObjectHandlers::NONE
};

static GMP: BuiltinClass = BuiltinClass {
    name: "gmp",
    methods: &[
        ("__construct", gmp_construct),
        ("__serialize", gmp_serialize_method),
        ("__unserialize", gmp_unserialize_method),
    ],
    create: Some(gmp_create),
    no_new: false,
    no_clone: false,
    inherit_to_implementors: false,
    on_inherit: None,
    ctor_error: None,
};

pub(super) const EXTENSION: ExtensionDefinition = {
    static FUNCTIONS: &[&[super::signatures::Function]] = &[FUNCS];
    static CLASSES: &[(&BuiltinClass, &ObjectHandlers)] = &[(&GMP, &OBJECT_HANDLERS)];

    ExtensionDefinition::builtin("gmp")
        .with_rust_functions(FUNCTIONS)
        .with_object_handlers(CLASSES)
        .with_custom_argument_check(checks_number_argument)
};

static FUNCS: &[crate::builtins::signatures::Function] = &[
    php_function!("gmp", gmp_init(
        php_param!(num: (int|string)),
        php_param!(base: int = php_default!(0))
    ) -> [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"GMP"))] }]),
    php_function!("gmp", gmp_import(
        php_param!(data: string),
        php_param!(word_size: int = php_default!(1)),
        php_param!(flags: int = ("GMP_MSW_FIRST | GMP_NATIVE_ENDIAN", crate::constexpr::CExpr::Binary(php_ast::BinOp::BitOr, Box::new(crate::constexpr::CExpr::Const { name: crate::zval::ZStr::from_slice(b"GMP_MSW_FIRST"), fallback: None, line: 1 }), Box::new(crate::constexpr::CExpr::Const { name: crate::zval::ZStr::from_slice(b"GMP_NATIVE_ENDIAN"), fallback: None, line: 1 }), 1)))
    ) -> [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"GMP"))] }]),
    php_function!("gmp", gmp_export(
        php_param!(num: [crate::types::TypeDecl { mask: 40, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"GMP"))] }]),
        php_param!(word_size: int = php_default!(1)),
        php_param!(flags: int = ("GMP_MSW_FIRST | GMP_NATIVE_ENDIAN", crate::constexpr::CExpr::Binary(php_ast::BinOp::BitOr, Box::new(crate::constexpr::CExpr::Const { name: crate::zval::ZStr::from_slice(b"GMP_MSW_FIRST"), fallback: None, line: 1 }), Box::new(crate::constexpr::CExpr::Const { name: crate::zval::ZStr::from_slice(b"GMP_NATIVE_ENDIAN"), fallback: None, line: 1 }), 1)))
    ) -> string),
    php_function!("gmp", gmp_intval(
        php_param!(num: [crate::types::TypeDecl { mask: 40, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"GMP"))] }])
    ) -> int),
    php_function!("gmp", gmp_strval(
        php_param!(num: [crate::types::TypeDecl { mask: 40, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"GMP"))] }]),
        php_param!(base: int = php_default!(10))
    ) -> string),
    php_function!("gmp", gmp_add(
        php_param!(num1: [crate::types::TypeDecl { mask: 40, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"GMP"))] }]),
        php_param!(num2: [crate::types::TypeDecl { mask: 40, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"GMP"))] }])
    ) -> [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"GMP"))] }]),
    php_function!("gmp", gmp_sub(
        php_param!(num1: [crate::types::TypeDecl { mask: 40, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"GMP"))] }]),
        php_param!(num2: [crate::types::TypeDecl { mask: 40, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"GMP"))] }])
    ) -> [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"GMP"))] }]),
    php_function!("gmp", gmp_mul(
        php_param!(num1: [crate::types::TypeDecl { mask: 40, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"GMP"))] }]),
        php_param!(num2: [crate::types::TypeDecl { mask: 40, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"GMP"))] }])
    ) -> [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"GMP"))] }]),
    php_function!("gmp", gmp_div_qr(
        php_param!(num1: [crate::types::TypeDecl { mask: 40, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"GMP"))] }]),
        php_param!(num2: [crate::types::TypeDecl { mask: 40, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"GMP"))] }]),
        php_param!(rounding_mode: int = php_constant_default!(GMP_ROUND_ZERO))
    ) -> array),
    php_function!("gmp", gmp_div_q(
        php_param!(num1: [crate::types::TypeDecl { mask: 40, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"GMP"))] }]),
        php_param!(num2: [crate::types::TypeDecl { mask: 40, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"GMP"))] }]),
        php_param!(rounding_mode: int = php_constant_default!(GMP_ROUND_ZERO))
    ) -> [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"GMP"))] }]),
    php_function!("gmp", gmp_div_r(
        php_param!(num1: [crate::types::TypeDecl { mask: 40, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"GMP"))] }]),
        php_param!(num2: [crate::types::TypeDecl { mask: 40, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"GMP"))] }]),
        php_param!(rounding_mode: int = php_constant_default!(GMP_ROUND_ZERO))
    ) -> [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"GMP"))] }]),
    php_function!("gmp", "gmp_div" => gmp_div_q(
        php_param!(num1: [crate::types::TypeDecl { mask: 40, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"GMP"))] }]),
        php_param!(num2: [crate::types::TypeDecl { mask: 40, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"GMP"))] }]),
        php_param!(rounding_mode: int = php_constant_default!(GMP_ROUND_ZERO))
    ) -> [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"GMP"))] }]),
    php_function!("gmp", gmp_mod(
        php_param!(num1: [crate::types::TypeDecl { mask: 40, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"GMP"))] }]),
        php_param!(num2: [crate::types::TypeDecl { mask: 40, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"GMP"))] }])
    ) -> [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"GMP"))] }]),
    php_function!("gmp", gmp_divexact(
        php_param!(num1: [crate::types::TypeDecl { mask: 40, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"GMP"))] }]),
        php_param!(num2: [crate::types::TypeDecl { mask: 40, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"GMP"))] }])
    ) -> [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"GMP"))] }]),
    php_function!("gmp", gmp_neg(
        php_param!(num: [crate::types::TypeDecl { mask: 40, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"GMP"))] }])
    ) -> [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"GMP"))] }]),
    php_function!("gmp", gmp_abs(
        php_param!(num: [crate::types::TypeDecl { mask: 40, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"GMP"))] }])
    ) -> [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"GMP"))] }]),
    php_function!("gmp", gmp_fact(
        php_param!(num: [crate::types::TypeDecl { mask: 40, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"GMP"))] }])
    ) -> [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"GMP"))] }]),
    php_function!("gmp", gmp_sqrt(
        php_param!(num: [crate::types::TypeDecl { mask: 40, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"GMP"))] }])
    ) -> [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"GMP"))] }]),
    php_function!("gmp", gmp_sqrtrem(
        php_param!(num: [crate::types::TypeDecl { mask: 40, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"GMP"))] }])
    ) -> array),
    php_function!("gmp", gmp_root(
        php_param!(num: [crate::types::TypeDecl { mask: 40, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"GMP"))] }]),
        php_param!(nth: int)
    ) -> [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"GMP"))] }]),
    php_function!("gmp", gmp_rootrem(
        php_param!(num: [crate::types::TypeDecl { mask: 40, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"GMP"))] }]),
        php_param!(nth: int)
    ) -> array),
    php_function!("gmp", gmp_pow(
        php_param!(num: [crate::types::TypeDecl { mask: 40, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"GMP"))] }]),
        php_param!(exponent: int)
    ) -> [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"GMP"))] }]),
    php_function!("gmp", gmp_powm(
        php_param!(num: [crate::types::TypeDecl { mask: 40, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"GMP"))] }]),
        php_param!(exponent: [crate::types::TypeDecl { mask: 40, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"GMP"))] }]),
        php_param!(modulus: [crate::types::TypeDecl { mask: 40, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"GMP"))] }])
    ) -> [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"GMP"))] }]),
    php_function!("gmp", gmp_perfect_square(
        php_param!(num: [crate::types::TypeDecl { mask: 40, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"GMP"))] }])
    ) -> bool),
    php_function!("gmp", gmp_perfect_power(
        php_param!(num: [crate::types::TypeDecl { mask: 40, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"GMP"))] }])
    ) -> bool),
    php_function!("gmp", gmp_prob_prime(
        php_param!(num: [crate::types::TypeDecl { mask: 40, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"GMP"))] }]),
        php_param!(repetitions: int = php_default!(10))
    ) -> int),
    php_function!("gmp", gmp_gcd(
        php_param!(num1: [crate::types::TypeDecl { mask: 40, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"GMP"))] }]),
        php_param!(num2: [crate::types::TypeDecl { mask: 40, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"GMP"))] }])
    ) -> [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"GMP"))] }]),
    php_function!("gmp", gmp_gcdext(
        php_param!(num1: [crate::types::TypeDecl { mask: 40, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"GMP"))] }]),
        php_param!(num2: [crate::types::TypeDecl { mask: 40, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"GMP"))] }])
    ) -> array),
    php_function!("gmp", gmp_lcm(
        php_param!(num1: [crate::types::TypeDecl { mask: 40, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"GMP"))] }]),
        php_param!(num2: [crate::types::TypeDecl { mask: 40, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"GMP"))] }])
    ) -> [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"GMP"))] }]),
    php_function!("gmp", gmp_invert(
        php_param!(num1: [crate::types::TypeDecl { mask: 40, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"GMP"))] }]),
        php_param!(num2: [crate::types::TypeDecl { mask: 40, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"GMP"))] }])
    ) -> [crate::types::TypeDecl { mask: 2, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"GMP"))] }]),
    php_function!("gmp", gmp_jacobi(
        php_param!(num1: [crate::types::TypeDecl { mask: 40, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"GMP"))] }]),
        php_param!(num2: [crate::types::TypeDecl { mask: 40, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"GMP"))] }])
    ) -> int),
    php_function!("gmp", gmp_legendre(
        php_param!(num1: [crate::types::TypeDecl { mask: 40, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"GMP"))] }]),
        php_param!(num2: [crate::types::TypeDecl { mask: 40, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"GMP"))] }])
    ) -> int),
    php_function!("gmp", gmp_kronecker(
        php_param!(num1: [crate::types::TypeDecl { mask: 40, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"GMP"))] }]),
        php_param!(num2: [crate::types::TypeDecl { mask: 40, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"GMP"))] }])
    ) -> int),
    php_function!("gmp", gmp_cmp(
        php_param!(num1: [crate::types::TypeDecl { mask: 40, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"GMP"))] }]),
        php_param!(num2: [crate::types::TypeDecl { mask: 40, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"GMP"))] }])
    ) -> int),
    php_function!("gmp", gmp_sign(
        php_param!(num: [crate::types::TypeDecl { mask: 40, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"GMP"))] }])
    ) -> int),
    php_function!("gmp", gmp_random_seed(
        php_param!(seed: [crate::types::TypeDecl { mask: 40, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"GMP"))] }])
    ) -> void),
    php_function!("gmp", gmp_random_bits(
        php_param!(bits: int)
    ) -> [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"GMP"))] }]),
    php_function!("gmp", gmp_random_range(
        php_param!(min: [crate::types::TypeDecl { mask: 40, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"GMP"))] }]),
        php_param!(max: [crate::types::TypeDecl { mask: 40, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"GMP"))] }])
    ) -> [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"GMP"))] }]),
    php_function!("gmp", gmp_and(
        php_param!(num1: [crate::types::TypeDecl { mask: 40, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"GMP"))] }]),
        php_param!(num2: [crate::types::TypeDecl { mask: 40, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"GMP"))] }])
    ) -> [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"GMP"))] }]),
    php_function!("gmp", gmp_or(
        php_param!(num1: [crate::types::TypeDecl { mask: 40, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"GMP"))] }]),
        php_param!(num2: [crate::types::TypeDecl { mask: 40, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"GMP"))] }])
    ) -> [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"GMP"))] }]),
    php_function!("gmp", gmp_com(
        php_param!(num: [crate::types::TypeDecl { mask: 40, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"GMP"))] }])
    ) -> [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"GMP"))] }]),
    php_function!("gmp", gmp_xor(
        php_param!(num1: [crate::types::TypeDecl { mask: 40, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"GMP"))] }]),
        php_param!(num2: [crate::types::TypeDecl { mask: 40, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"GMP"))] }])
    ) -> [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"GMP"))] }]),
    php_function!("gmp", gmp_setbit(
        php_param!(num: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"GMP"))] }]),
        php_param!(index: int),
        php_param!(value: bool = php_default!(true))
    ) -> void),
    php_function!("gmp", gmp_clrbit(
        php_param!(num: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"GMP"))] }]),
        php_param!(index: int)
    ) -> void),
    php_function!("gmp", gmp_testbit(
        php_param!(num: [crate::types::TypeDecl { mask: 40, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"GMP"))] }]),
        php_param!(index: int)
    ) -> bool),
    php_function!("gmp", gmp_scan0(
        php_param!(num1: [crate::types::TypeDecl { mask: 40, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"GMP"))] }]),
        php_param!(start: int)
    ) -> int),
    php_function!("gmp", gmp_scan1(
        php_param!(num1: [crate::types::TypeDecl { mask: 40, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"GMP"))] }]),
        php_param!(start: int)
    ) -> int),
    php_function!("gmp", gmp_popcount(
        php_param!(num: [crate::types::TypeDecl { mask: 40, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"GMP"))] }])
    ) -> int),
    php_function!("gmp", gmp_hamdist(
        php_param!(num1: [crate::types::TypeDecl { mask: 40, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"GMP"))] }]),
        php_param!(num2: [crate::types::TypeDecl { mask: 40, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"GMP"))] }])
    ) -> int),
    php_function!("gmp", gmp_nextprime(
        php_param!(num: [crate::types::TypeDecl { mask: 40, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"GMP"))] }])
    ) -> [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"GMP"))] }]),
    php_function!("gmp", gmp_binomial(
        php_param!(n: [crate::types::TypeDecl { mask: 40, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"GMP"))] }]),
        php_param!(k: int)
    ) -> [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"GMP"))] }]),
];

#[cfg(test)]
mod tests {
    use super::*;

    /// `gmp_prob_prime` must agree with GMP for primes well past 64 bits;
    /// the reference answers below come from `php -n` with the real ext/gmp.
    #[test]
    fn probab_prime_p_large() {
        let prime = |d: &str| d.parse::<BigInt>().unwrap();
        for d in [
            "72057594037928017",
            "288230376151711813",
            "1152921504606847009",
            "1267650600228229401496703205653",
            "1267650600228229401496703218439",
        ] {
            assert_eq!(probab_prime_p(&prime(d), 0), 1, "{d}");
        }
        // composite: 2^64 + 1 = 274177 * 67280421310721
        let composite = (BigInt::one() << 64u32) + 1u32;
        assert_eq!(probab_prime_p(&composite, 25), 0);
    }
}

// Owns native handles/scalars only; no collectable PHP references.
crate::native_leaf!(GmpData, GmpData { num: _ });
