use super::array_key_exists_fast;
use crate::array::{Key, ZArray};
use crate::zval::{ZRef, Zval};

#[test]
fn direct_and_referenced_keys_preserve_decimal_offsets_and_nulls() {
    let _request = crate::RequestGuard::begin();
    let mut array = ZArray::new();
    for index in [0, -1, 12, i64::MIN, i64::MAX] {
        array.set(Key::Int(index), Zval::Null);
    }
    array.set(Key::from("01"), Zval::Bool(false));
    array.set(Key::from("name"), Zval::Null);
    let subject = Zval::arr(array);
    let indirect = Zval::Ref(ZRef::new(subject.clone()));
    for (key, expected) in [
        (Zval::Long(-1), true),
        (Zval::Bool(false), true),
        (Zval::Bool(true), false),
        (Zval::str("12"), true),
        (Zval::str("-1"), true),
        (Zval::str("01"), true),
        (Zval::str("012"), false),
        (Zval::str("+12"), false),
        (Zval::str("-0"), false),
        (Zval::str("9223372036854775807"), true),
        (Zval::str("-9223372036854775808"), true),
        (Zval::str("9223372036854775808"), false),
        (Zval::str("name"), true),
    ] {
        if let Zval::Str(s) = &key {
            let _ = s.array_hash();
        }
        assert_eq!(array_key_exists_fast(&subject, &key), Some(expected));
        let key = Zval::Ref(ZRef::new(key));
        assert_eq!(array_key_exists_fast(&indirect, &key), Some(expected));
    }
    assert_eq!(array_key_exists_fast(&subject, &Zval::Null), None);
    let key = ZRef::new(Zval::Long(0));
    let _guard = key.borrow_mut();
    assert_eq!(
        array_key_exists_fast(&Zval::Null, &Zval::Ref(key.clone())),
        None
    );
}
