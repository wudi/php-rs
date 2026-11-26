//! Bounded typed arguments and validation for native rule printf formats.
#![forbid(unsafe_code)]
use std::ffi::CStr;

pub(super) enum RuleArgument<'a> {
    Text(&'a CStr),
    Word(u32),
    Quad(u64),
    Float(f64),
}

// The database may contain arbitrary bytes. Validate the conversion and its
// argument type before calling snprintf, including for compiled magic files.
pub(super) fn check_rule_format(
    format: &[u8],
    argument: &RuleArgument<'_>,
) -> Result<bool, String> {
    let mut i = 0;
    let mut used = false;
    let mut signed = false;
    while i < format.len() {
        if format[i] != b'%' {
            i += 1;
            continue;
        }
        i += 1;
        if format.get(i) == Some(&b'%') {
            i += 1;
            continue;
        }
        while format.get(i).is_some_and(|byte| b"#0.'+- ".contains(byte)) {
            i += 1;
        }
        if format.get(i) == Some(&b'*') {
            return Err("* not allowed in format".to_owned());
        }
        for field in ["width", "precision"] {
            let mut number = 0u32;
            while let Some(digit @ b'0'..=b'9') = format.get(i) {
                number = number
                    .saturating_mul(10)
                    .saturating_add(u32::from(digit - b'0'));
                i += 1;
            }
            if number >= 1024 {
                return Err(format!("field {field} too large: {number}"));
            }
            if field == "width" && format.get(i) == Some(&b'.') {
                i += 1;
            } else {
                break;
            }
        }
        let length_start = i;
        while format.get(i).is_some_and(|byte| b"hljztL".contains(byte)) {
            i += 1;
        }
        let length = &format[length_start..i];
        let conversion = format.get(i).copied().unwrap_or(0);
        if !conversion.is_ascii_alphabetic() {
            return Err(format!("bad format char: {}", char::from(conversion)));
        }
        let valid = match argument {
            RuleArgument::Text(_) => length.is_empty() && conversion == b's',
            RuleArgument::Word(_) => {
                matches!(length, b"" | b"h" | b"hh")
                    && b"diuoxXc".contains(&conversion)
                    && (conversion != b'c' || length.is_empty())
            }
            RuleArgument::Quad(_) => length == b"ll" && b"diuoxX".contains(&conversion),
            RuleArgument::Float(_) => {
                matches!(length, b"" | b"l") && b"eEfFgGaA".contains(&conversion)
            }
        };
        if used || !valid {
            return Err("invalid conversion for rule operand".to_owned());
        }
        used = true;
        signed = matches!(conversion, b'd' | b'i' | b'c');
        i += 1;
    }
    Ok(signed)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn native_argument_validation_rejects_mismatches_and_tracks_signed_conversions() {
        assert_eq!(
            check_rule_format(b"%% %lld trailing unsigned", &RuleArgument::Quad(u64::MAX)),
            Ok(true)
        );
        assert_eq!(
            check_rule_format(b"%u trailing signed", &RuleArgument::Word(u32::MAX)),
            Ok(false)
        );
        assert_eq!(check_rule_format(b"%c", &RuleArgument::Word(65)), Ok(true));
        assert!(check_rule_format(b"%s", &RuleArgument::Text(c"bytes")).is_ok());
        for format in [
            b"%n".as_slice(),
            b"%p",
            b"%s%s",
            b"%*s",
            b"%1024s",
            b"%.1024s",
            b"%lls",
        ] {
            assert!(check_rule_format(format, &RuleArgument::Text(c"bytes")).is_err());
        }
        assert!(check_rule_format(b"%f", &RuleArgument::Word(0)).is_err());
        assert!(check_rule_format(b"%d", &RuleArgument::Float(0.0)).is_err());
    }
}
