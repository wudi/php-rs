//! Shared bridge from the binary codecs to PHP's object restoration and
//! reference fixups. Binary-format IDs are translated to PHP value slots.

use super::*;

#[cfg(feature = "ext-redis-igbinary")]
pub(super) mod igbinary;
#[cfg(feature = "ext-redis-msgpack")]
pub(super) mod msgpack;

#[derive(Default)]
struct PhpValue {
    data: Vec<u8>,
    slots: usize,
    strings: Vec<crate::zval::ZStr>,
}

impl PhpValue {
    fn slot(&mut self) -> usize {
        self.slots += 1;
        self.slots
    }

    fn finish(self, vm: &mut Vm) -> Option<Zval> {
        crate::builtins::serialize::unserialize_binary(vm, &self.data, &self.strings)
    }

    fn number(&mut self, n: impl itoa::Integer) {
        self.data
            .extend_from_slice(itoa::Buffer::new().format(n).as_bytes());
    }

    fn tagged_number(&mut self, tag: u8, n: impl itoa::Integer, end: u8) {
        self.data.extend_from_slice(&[tag, b':']);
        self.number(n);
        self.data.push(end);
    }

    fn null(&mut self) {
        self.data.extend_from_slice(b"N;");
    }

    fn boolean(&mut self, value: bool) {
        self.data
            .extend_from_slice(if value { b"b:1;" } else { b"b:0;" });
    }

    fn integer(&mut self, value: i64) {
        self.tagged_number(b'i', value, b';');
    }

    fn double(&mut self, value: f64) {
        // The private binary input token preserves the original f64 bits.
        self.tagged_number(b'F', value.to_bits(), b';');
    }

    fn quoted(&mut self, tag: u8, value: &[u8], end: u8) {
        self.tagged_number(tag, value.len(), b':');
        self.data.push(b'"');
        self.data.extend_from_slice(value);
        self.data.extend_from_slice(&[b'"', end]);
    }

    fn string(&mut self, value: &[u8]) {
        self.quoted(b's', value, b';');
    }

    #[cfg(feature = "ext-redis-igbinary")]
    fn interned(&mut self, index: usize) {
        self.tagged_number(b'q', index, b';');
    }

    fn array(&mut self, count: usize) {
        self.tagged_number(b'a', count, b':');
        self.data.push(b'{');
    }

    fn object(&mut self, name: &[u8], count: usize) {
        self.quoted(b'O', name, b':');
        self.number(count);
        self.data.extend_from_slice(b":{");
    }

    fn enumeration(&mut self, name: &[u8], case: &[u8]) {
        let mut name = name.to_vec();
        name.push(b':');
        name.extend_from_slice(case);
        self.quoted(b'E', &name, b';');
    }

    fn custom(&mut self, name: &[u8], payload: &[u8], trailing_nul: bool) {
        self.quoted(b'C', name, b':');
        self.number(payload.len() + usize::from(trailing_nul));
        self.data.extend_from_slice(b":{");
        self.data.extend_from_slice(payload);
        if trailing_nul {
            self.data.push(0);
        }
        self.end();
    }

    fn end(&mut self) {
        self.data.push(b'}');
    }

    fn alias(&mut self, id: usize, reference: bool, object: bool) {
        let tag = if reference {
            b'R'
        } else {
            self.slot();
            if object { b'r' } else { b'p' }
        };
        self.tagged_number(tag, id, b';');
    }
}

fn take<'a>(input: &mut &'a [u8], len: usize) -> Option<&'a [u8]> {
    let (bytes, rest) = input.split_at_checked(len)?;
    *input = rest;
    Some(bytes)
}

#[cfg(feature = "ext-redis-igbinary")]
fn read_byte(input: &mut &[u8]) -> Option<u8> {
    Some(take(input, 1)?[0])
}

fn array_entries(array: &crate::array::ArrayHandle) -> crate::owned_vec::OwnedVec<(Key, Zval)> {
    array.map_entries_owned(|k, v| {
        let value = match v {
            Zval::Ref(reference) if reference.refcount() == 1 => reference.get(),
            v => v.clone(),
        };
        (k.clone(), value)
    })
}
