//! TDS <-> PHP value conversion, column metadata, and `SQLSRV_*TYPE_*` encoding.

#![forbid(unsafe_code)]

use rust_decimal::Decimal;
use tiberius::{Column, ColumnData, ColumnType};

use crate::array::{Key, ZArray};
use crate::vm::Vm;
use crate::zval::{ZStr, Zval};

/// SQLSRV PHP type IDs (`php_sqlsrv.h`).
pub const PHPTYPE_NULL: i64 = 1;
pub const PHPTYPE_INT: i64 = 2;
pub const PHPTYPE_FLOAT: i64 = 3;
pub const PHPTYPE_DATETIME: i64 = 5;
pub const PHPTYPE_STRING_BASE: i64 = 4;
pub const PHPTYPE_STREAM_BASE: i64 = 6;

/// SQLSRV encoding constants.
pub const ENC_BINARY: i64 = 2;
pub const ENC_CHAR: i64 = 3;
pub const ENC_UTF8: i64 = 65001;
pub const ENC_DEFAULT: i64 = 1;

/// SQLSRV nullable constants.
pub const NULLABLE_NO: i64 = 0;
pub const NULLABLE_YES: i64 = 1;
pub const NULLABLE_UNKNOWN: i64 = 2;

/// ODBC / SQLSRV SQL type codes returned by `sqlsrv_field_metadata()`.
pub const SQLTYPE_BIGINT: i64 = -5;
pub const SQLTYPE_BIT: i64 = -7;
pub const SQLTYPE_DATE: i64 = 91;
pub const SQLTYPE_DATETIME: i64 = 93;
pub const SQLTYPE_DATETIME2: i64 = 93;
pub const SQLTYPE_DATETIMEOFFSET: i64 = -155;
pub const SQLTYPE_FLOAT: i64 = 6;
pub const SQLTYPE_IMAGE: i64 = -4;
pub const SQLTYPE_INT: i64 = 4;
pub const SQLTYPE_MONEY: i64 = 3;
pub const SQLTYPE_NTEXT: i64 = -10;
pub const SQLTYPE_REAL: i64 = 7;
pub const SQLTYPE_SMALLDATETIME: i64 = 93;
pub const SQLTYPE_SMALLINT: i64 = 5;
pub const SQLTYPE_SMALLMONEY: i64 = 3;
pub const SQLTYPE_TEXT: i64 = -1;
pub const SQLTYPE_TIME: i64 = -154;
pub const SQLTYPE_TIMESTAMP: i64 = -2;
pub const SQLTYPE_TINYINT: i64 = -6;
pub const SQLTYPE_UNIQUEIDENTIFIER: i64 = -11;
pub const SQLTYPE_UDT: i64 = -151;
pub const SQLTYPE_XML: i64 = -152;
pub const SQLTYPE_BINARY: i64 = -2;
pub const SQLTYPE_CHAR: i64 = 1;
pub const SQLTYPE_DECIMAL: i64 = 3;
pub const SQLTYPE_NCHAR: i64 = -8;
pub const SQLTYPE_NUMERIC: i64 = 2;
pub const SQLTYPE_NVARCHAR: i64 = -9;
pub const SQLTYPE_VARBINARY: i64 = -3;
pub const SQLTYPE_VARCHAR: i64 = 12;

/// Encode a `SQLSRV_PHPTYPE_STRING($enc)` or `SQLSRV_PHPTYPE_STREAM($enc)` descriptor.
pub fn encode_phptype(base: i64, encoding: i64) -> i64 {
    (encoding << 4) | (base & 0x0F)
}

/// Decode a `SQLSRV_PHPTYPE_*` descriptor into `(base, encoding)`.
pub fn decode_phptype(desc: i64) -> (i64, i64) {
    (desc & 0x0F, desc >> 4)
}

/// Encode a parameterized `SQLSRV_SQLTYPE_*` descriptor matching `msphpsql`'s bit layout:
/// bits 0..8: SQL type (signed 9-bit / low byte), bits 9..23: size/precision, bits 24..31: scale.
pub fn encode_sqltype(sql_type: i64, size_or_prec: i64, scale: i64) -> i64 {
    let t = sql_type & 0x1FF;
    let sz = (size_or_prec & 0x7FFF) << 9;
    let sc = (scale & 0xFF) << 24;
    t | sz | sc
}

/// Column metadata extracted from a TDS `Column`.
#[derive(Clone, Debug)]
pub struct ColumnMeta {
    pub name: String,
    pub sql_type: i64,
    pub decl_type: &'static str,
    pub native_type: &'static str,
    pub size: Option<i64>,
    pub precision: Option<i64>,
    pub scale: Option<i64>,
    pub nullable: i64,
}

impl ColumnMeta {
    pub fn from_tiberius(col: &Column) -> Self {
        let (sql_type, decl_type, native_type, size, precision, scale) = match col.column_type() {
            ColumnType::Null => (SQLTYPE_VARCHAR, "null", "null", None, None, None),
            ColumnType::Bit | ColumnType::Bitn => (SQLTYPE_BIT, "bit", "bit", None, Some(1), None),
            ColumnType::Int1 => (SQLTYPE_TINYINT, "tinyint", "tinyint", None, Some(3), None),
            ColumnType::Int2 => (
                SQLTYPE_SMALLINT,
                "smallint",
                "smallint",
                None,
                Some(5),
                None,
            ),
            ColumnType::Int4 => (SQLTYPE_INT, "int", "int", None, Some(10), None),
            ColumnType::Int8 => (SQLTYPE_BIGINT, "bigint", "bigint", None, Some(19), None),
            ColumnType::Intn => (SQLTYPE_INT, "int", "int", None, Some(10), None),
            ColumnType::Float4 => (SQLTYPE_REAL, "real", "real", None, Some(24), None),
            ColumnType::Float8 | ColumnType::Floatn => {
                (SQLTYPE_FLOAT, "float", "float", None, Some(53), None)
            }
            ColumnType::Decimaln => (
                SQLTYPE_DECIMAL,
                "decimal",
                "decimal",
                None,
                Some(18),
                Some(0),
            ),
            ColumnType::Numericn => (
                SQLTYPE_NUMERIC,
                "numeric",
                "numeric",
                None,
                Some(18),
                Some(0),
            ),
            ColumnType::Money => (SQLTYPE_MONEY, "money", "money", None, Some(19), Some(4)),
            ColumnType::Money4 => (
                SQLTYPE_SMALLMONEY,
                "smallmoney",
                "smallmoney",
                None,
                Some(10),
                Some(4),
            ),
            ColumnType::Guid => (
                SQLTYPE_UNIQUEIDENTIFIER,
                "uniqueidentifier",
                "uniqueidentifier",
                Some(36),
                None,
                None,
            ),
            ColumnType::BigChar => (SQLTYPE_CHAR, "char", "char", Some(8000), None, None),
            ColumnType::BigVarChar => (
                SQLTYPE_VARCHAR,
                "varchar",
                "varchar",
                Some(8000),
                None,
                None,
            ),
            ColumnType::NChar => (SQLTYPE_NCHAR, "nchar", "nchar", Some(4000), None, None),
            ColumnType::NVarchar => (
                SQLTYPE_NVARCHAR,
                "nvarchar",
                "nvarchar",
                Some(4000),
                None,
                None,
            ),
            ColumnType::Text => (SQLTYPE_TEXT, "text", "text", Some(2147483647), None, None),
            ColumnType::NText => (
                SQLTYPE_NTEXT,
                "ntext",
                "ntext",
                Some(1073741823),
                None,
                None,
            ),
            ColumnType::Xml => (SQLTYPE_XML, "xml", "xml", Some(0), None, None),
            ColumnType::BigBinary => (SQLTYPE_BINARY, "binary", "binary", Some(8000), None, None),
            ColumnType::BigVarBin => (
                SQLTYPE_VARBINARY,
                "varbinary",
                "varbinary",
                Some(8000),
                None,
                None,
            ),
            ColumnType::Image => (
                SQLTYPE_IMAGE,
                "image",
                "image",
                Some(2147483647),
                None,
                None,
            ),
            ColumnType::Daten => (SQLTYPE_DATE, "date", "date", Some(10), None, None),
            ColumnType::Timen => (SQLTYPE_TIME, "time", "time", Some(16), None, Some(7)),
            ColumnType::Datetime | ColumnType::Datetimen => (
                SQLTYPE_DATETIME,
                "datetime",
                "datetime",
                Some(23),
                None,
                Some(3),
            ),
            ColumnType::Datetime4 => (
                SQLTYPE_SMALLDATETIME,
                "smalldatetime",
                "smalldatetime",
                Some(16),
                None,
                Some(0),
            ),
            ColumnType::Datetime2 => (
                SQLTYPE_DATETIME2,
                "datetime2",
                "datetime2",
                Some(27),
                None,
                Some(7),
            ),
            ColumnType::DatetimeOffsetn => (
                SQLTYPE_DATETIMEOFFSET,
                "datetimeoffset",
                "datetimeoffset",
                Some(34),
                None,
                Some(7),
            ),
            ColumnType::Udt => (SQLTYPE_UDT, "udt", "udt", None, None, None),
            ColumnType::SSVariant => (
                SQLTYPE_VARCHAR,
                "sql_variant",
                "sql_variant",
                None,
                None,
                None,
            ),
        };
        Self {
            name: col.name().to_string(),
            sql_type,
            decl_type,
            native_type,
            size,
            precision,
            scale,
            nullable: NULLABLE_UNKNOWN,
        }
    }

    pub fn to_sqlsrv_metadata_array(&self) -> ZArray {
        let mut arr = ZArray::new();
        arr.set(
            Key::Str(ZStr::from_slice(b"Name")),
            Zval::from(self.name.as_str()),
        );
        arr.set(
            Key::Str(ZStr::from_slice(b"Type")),
            Zval::Long(self.sql_type),
        );
        arr.set(
            Key::Str(ZStr::from_slice(b"Size")),
            self.size.map(Zval::Long).unwrap_or(Zval::Null),
        );
        arr.set(
            Key::Str(ZStr::from_slice(b"Precision")),
            self.precision.map(Zval::Long).unwrap_or(Zval::Null),
        );
        arr.set(
            Key::Str(ZStr::from_slice(b"Scale")),
            self.scale.map(Zval::Long).unwrap_or(Zval::Null),
        );
        arr.set(
            Key::Str(ZStr::from_slice(b"Nullable")),
            Zval::Long(self.nullable),
        );
        arr
    }
}

/// Materialized TDS value stored in a result row buffer.
#[derive(Clone, Debug, PartialEq)]
pub enum SqlValue {
    Null,
    Bool(bool),
    I64(i64),
    F64(f64),
    Decimal(Decimal),
    String(String),
    Bytes(Vec<u8>),
    Guid(String),
    Date(String),
    Time(String),
    DateTime(String),
    DateTimeOffset(String),
}

impl SqlValue {
    /// Approximate memory footprint in bytes for `ClientBufferMaxKBSize` accounting.
    pub fn approx_bytes(&self) -> usize {
        match self {
            Self::Null | Self::Bool(_) | Self::I64(_) | Self::F64(_) | Self::Decimal(_) => 16,
            Self::String(s)
            | Self::Guid(s)
            | Self::Date(s)
            | Self::Time(s)
            | Self::DateTime(s)
            | Self::DateTimeOffset(s) => 24 + s.len(),
            Self::Bytes(b) => 24 + b.len(),
        }
    }

    /// Convert a `tiberius::ColumnData` into an owned `SqlValue`.
    pub fn from_column_data(data: &ColumnData<'_>) -> Self {
        match data {
            ColumnData::U8(Some(v)) => Self::I64(i64::from(*v)),
            ColumnData::I16(Some(v)) => Self::I64(i64::from(*v)),
            ColumnData::I32(Some(v)) => Self::I64(i64::from(*v)),
            ColumnData::I64(Some(v)) => Self::I64(*v),
            ColumnData::F32(Some(v)) => Self::F64(f64::from(*v)),
            ColumnData::F64(Some(v)) => Self::F64(*v),
            ColumnData::Bit(Some(v)) => Self::Bool(*v),
            ColumnData::String(Some(s)) => Self::String(s.to_string()),
            ColumnData::Binary(Some(b)) => Self::Bytes(b.to_vec()),
            ColumnData::Guid(Some(u)) => Self::Guid(u.to_string().to_ascii_uppercase()),
            ColumnData::Numeric(Some(n)) => {
                let d = Decimal::from_i128_with_scale(n.value(), u32::from(n.scale()));
                Self::Decimal(d)
            }
            ColumnData::Xml(Some(x)) => Self::String(x.to_string()),
            ColumnData::Date(Some(d)) => {
                let date = tiberius_date_to_time(*d);
                Self::Date(format!(
                    "{:04}-{:02}-{:02}",
                    date.year(),
                    u8::from(date.month()),
                    date.day()
                ))
            }
            ColumnData::Time(Some(t)) => {
                let tm = tiberius_time_to_time(*t);
                Self::Time(format_time_hms_ns(
                    tm.hour(),
                    tm.minute(),
                    tm.second(),
                    tm.nanosecond(),
                ))
            }
            ColumnData::DateTime(Some(dt)) => {
                let pdt = tiberius_datetime_to_time(*dt);
                Self::DateTime(format_primitive_dt(pdt))
            }
            ColumnData::SmallDateTime(Some(dt)) => {
                let pdt = tiberius_smalldatetime_to_time(*dt);
                Self::DateTime(format_primitive_dt(pdt))
            }
            ColumnData::DateTime2(Some(dt)) => {
                let pdt = tiberius_datetime2_to_time(*dt);
                Self::DateTime(format_primitive_dt(pdt))
            }
            ColumnData::DateTimeOffset(Some(dto)) => {
                let odt = tiberius_datetimeoffset_to_time(*dto);
                let off_mins = odt.offset().whole_minutes();
                let sign = if off_mins < 0 { '-' } else { '+' };
                let abs_m = off_mins.unsigned_abs();
                let hh = abs_m / 60;
                let mm = abs_m % 60;
                Self::DateTimeOffset(format!(
                    "{:04}-{:02}-{:02} {} {sign}{hh:02}:{mm:02}",
                    odt.year(),
                    u8::from(odt.month()),
                    odt.day(),
                    format_time_hms_ns(odt.hour(), odt.minute(), odt.second(), odt.nanosecond())
                ))
            }
            _ => Self::Null,
        }
    }

    /// Convert to a PHP `Zval` applying formatting options.
    pub fn to_zval(&self, vm: &mut Vm, opts: &FormatOptions) -> Zval {
        match self {
            Self::Null => Zval::Null,
            Self::Bool(b) => {
                let n = i64::from(*b);
                if opts.stringify_fetches && !opts.fetches_numeric_type {
                    Zval::from(if *b { "1" } else { "0" })
                } else {
                    Zval::Long(n)
                }
            }
            Self::I64(n) => {
                if opts.stringify_fetches && !opts.fetches_numeric_type {
                    Zval::from(n.to_string())
                } else {
                    Zval::Long(*n)
                }
            }
            Self::F64(f) => {
                if opts.stringify_fetches && !opts.fetches_numeric_type {
                    Zval::from(f.to_string())
                } else {
                    Zval::Double(*f)
                }
            }
            Self::Decimal(d) => Zval::from(format_decimal(*d, opts)),
            Self::String(s) | Self::Guid(s) => Zval::from(s.as_str()),
            Self::Bytes(b) => Zval::Str(ZStr::new(b.clone())),
            Self::Date(s) | Self::Time(s) | Self::DateTime(s) | Self::DateTimeOffset(s) => {
                if opts.return_dates_as_strings {
                    Zval::from(s.as_str())
                } else {
                    make_php_datetime(vm, s).unwrap_or_else(|| Zval::from(s.as_str()))
                }
            }
        }
    }

    /// Convert to a PHP `Zval` honoring an explicit `SQLSRV_PHPTYPE_*` override (`sqlsrv_get_field`).
    pub fn to_zval_as_phptype(&self, vm: &mut Vm, phptype: i64, opts: &FormatOptions) -> Zval {
        if matches!(self, Self::Null) {
            return Zval::Null;
        }
        let (base, _enc) = decode_phptype(phptype);
        match base {
            PHPTYPE_INT => match self {
                Self::I64(n) => Zval::Long(*n),
                Self::Bool(b) => Zval::Long(i64::from(*b)),
                Self::F64(f) => Zval::Long(*f as i64),
                Self::Decimal(d) => Zval::Long(d.to_string().parse::<f64>().unwrap_or(0.0) as i64),
                Self::String(s) => Zval::Long(s.trim().parse::<i64>().unwrap_or(0)),
                _ => Zval::Long(0),
            },
            PHPTYPE_FLOAT => match self {
                Self::F64(f) => Zval::Double(*f),
                Self::I64(n) => Zval::Double(*n as f64),
                Self::Bool(b) => Zval::Double(if *b { 1.0 } else { 0.0 }),
                Self::Decimal(d) => Zval::Double(d.to_string().parse::<f64>().unwrap_or(0.0)),
                Self::String(s) => Zval::Double(s.trim().parse::<f64>().unwrap_or(0.0)),
                _ => Zval::Double(0.0),
            },
            PHPTYPE_DATETIME => {
                let s = self.as_string_lossy(opts);
                make_php_datetime(vm, &s).unwrap_or_else(|| Zval::from(s))
            }
            PHPTYPE_STRING_BASE => match self {
                Self::Bytes(b) => Zval::Str(ZStr::new(b.clone())),
                _ => Zval::from(self.as_string_lossy(opts)),
            },
            PHPTYPE_STREAM_BASE => {
                let bytes = match self {
                    Self::Bytes(b) => b.clone(),
                    _ => self.as_string_lossy(opts).into_bytes(),
                };
                let o = crate::builtins::streams::Opened::new(
                    crate::resource::StreamData::Memory {
                        buf: bytes,
                        pos: 0,
                        smax: usize::MAX,
                        spill: None,
                    },
                    None,
                    "MEMORY",
                    b"rb",
                );
                let st = o.into_stream(vm, b"", true, false, "sqlsrv");
                crate::resource::make_resource(vm, crate::resource::ResourceKind::Stream(st))
            }
            _ => self.to_zval(vm, opts),
        }
    }

    pub fn as_string_lossy(&self, opts: &FormatOptions) -> String {
        match self {
            Self::Null => String::new(),
            Self::Bool(b) => if *b { "1" } else { "0" }.to_string(),
            Self::I64(n) => n.to_string(),
            Self::F64(f) => f.to_string(),
            Self::Decimal(d) => format_decimal(*d, opts),
            Self::String(s)
            | Self::Guid(s)
            | Self::Date(s)
            | Self::Time(s)
            | Self::DateTime(s)
            | Self::DateTimeOffset(s) => s.clone(),
            Self::Bytes(b) => String::from_utf8_lossy(b).into_owned(),
        }
    }
}

/// Formatting options controlling how TDS values convert to PHP values.
#[derive(Clone, Copy, Debug)]
pub struct FormatOptions {
    pub return_dates_as_strings: bool,
    pub fetches_numeric_type: bool,
    pub stringify_fetches: bool,
    pub format_decimals: bool,
    pub decimal_places: i64,
}

impl FormatOptions {
    pub fn for_sqlsrv(
        return_dates_as_strings: bool,
        format_decimals: bool,
        decimal_places: i64,
    ) -> Self {
        Self {
            return_dates_as_strings,
            fetches_numeric_type: true,
            stringify_fetches: false,
            format_decimals,
            decimal_places,
        }
    }

    pub fn for_pdo(
        fetches_datetime_type: bool,
        fetches_numeric_type: bool,
        stringify_fetches: bool,
        format_decimals: bool,
        decimal_places: i64,
    ) -> Self {
        Self {
            return_dates_as_strings: !fetches_datetime_type,
            fetches_numeric_type,
            stringify_fetches,
            format_decimals,
            decimal_places,
        }
    }
}

/// Format a `rust_decimal::Decimal` respecting `FormatDecimals` and `DecimalPlaces`.
pub fn format_decimal(d: Decimal, opts: &FormatOptions) -> String {
    let mut s = if opts.decimal_places >= 0 && opts.decimal_places <= 28 {
        let rounded = d.round_dp(opts.decimal_places as u32);
        format!("{:.*}", opts.decimal_places as usize, rounded)
    } else {
        d.to_string()
    };
    if !opts.format_decimals {
        // Default msphpsql behavior strips leading zero on (-1, 1) decimals (e.g. ".50").
        if let Some(rest) = s.strip_prefix("0.") {
            s = format!(".{rest}");
        } else if let Some(rest) = s.strip_prefix("-0.") {
            s = format!("-.{rest}");
        }
    }
    s
}

/// Construct a PHP `DateTime` object from a formatted SQL Server date/time string.
pub fn make_php_datetime(vm: &mut Vm, formatted: &str) -> Option<Zval> {
    let ce = vm.find_class_noload(b"datetime")?;
    let obj = vm.instantiate(&ce)?;
    let ctor = ce.methods.get(b"__construct".as_slice()).cloned()?;
    let prev_ex = vm.exception.take();
    vm.call_method_func(obj.clone(), ctor, vec![Zval::from(formatted)]);
    if vm.exception.is_some() {
        vm.exception = prev_ex;
        return None;
    }
    vm.exception = prev_ex;
    Some(Zval::Obj(obj))
}

/// Bound parameter direction.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ParamDirection {
    In,
    Out,
    InOut,
}

/// Owned SQL parameter value ready to send over TDS.
#[derive(Clone, Debug)]
pub enum SqlParamValue {
    Null,
    Bool(bool),
    I64(i64),
    F64(f64),
    String(String),
    Bytes(Vec<u8>),
}

impl SqlParamValue {
    pub fn from_zval(vm: &mut Vm, val: &Zval, as_binary: bool) -> Self {
        let v = val.deref();
        match &v {
            Zval::Null | Zval::Undef => Self::Null,
            Zval::Bool(b) => Self::Bool(*b),
            Zval::Long(n) => Self::I64(*n),
            Zval::Double(f) => Self::F64(*f),
            Zval::Str(s) => {
                if as_binary {
                    Self::Bytes(s.as_bytes().to_vec())
                } else {
                    Self::String(String::from_utf8_lossy(s.as_bytes()).into_owned())
                }
            }
            Zval::Obj(o) => {
                // If DateTimeInterface, format as ISO datetime string.
                let ce = o.ce();
                let is_dt = ce
                    .interfaces
                    .iter()
                    .any(|i| i.lcname.as_bytes() == b"datetimeinterface")
                    || ce.name.as_bytes().eq_ignore_ascii_case(b"datetime")
                    || ce
                        .name
                        .as_bytes()
                        .eq_ignore_ascii_case(b"datetimeimmutable");
                if is_dt && let Some(fmt_fn) = ce.methods.get(b"format".as_slice()).cloned() {
                    let res =
                        vm.call_method_func(o.clone(), fmt_fn, vec![Zval::from("Y-m-d H:i:s.u")]);
                    if let Some(Zval::Str(s)) = res.map(|r| r.deref()) {
                        return Self::String(String::from_utf8_lossy(s.as_bytes()).into_owned());
                    }
                }
                let bytes = vm.zval_to_bytes_silent(&v);
                if as_binary {
                    Self::Bytes(bytes)
                } else {
                    Self::String(String::from_utf8_lossy(&bytes).into_owned())
                }
            }
            Zval::Resource(r) => {
                // Read stream contents for LOB / stream parameters.
                let mut data = Vec::new();
                if let Some(mut s) = crate::resource::stream_of_resource(vm, r) {
                    while let Some(chunk) = s.read_some(8192, vm) {
                        if chunk.is_empty() {
                            break;
                        }
                        data.extend_from_slice(&chunk);
                    }
                }
                if as_binary {
                    Self::Bytes(data)
                } else {
                    Self::String(String::from_utf8_lossy(&data).into_owned())
                }
            }
            _ => {
                let bytes = vm.zval_to_bytes_silent(&v);
                if as_binary {
                    Self::Bytes(bytes)
                } else {
                    Self::String(String::from_utf8_lossy(&bytes).into_owned())
                }
            }
        }
    }

    pub fn bind_to_query<'a>(&'a self, q: &mut tiberius::Query<'a>) {
        match self {
            Self::Null => q.bind(Option::<&str>::None),
            Self::Bool(b) => q.bind(*b),
            Self::I64(n) => q.bind(*n),
            Self::F64(f) => q.bind(*f),
            Self::String(s) => q.bind(s.as_str()),
            Self::Bytes(b) => q.bind(b.as_slice()),
        }
    }
}

fn format_time_hms_ns(h: u8, m: u8, s: u8, ns: u32) -> String {
    if ns == 0 {
        format!("{h:02}:{m:02}:{s:02}")
    } else {
        let frac = format!("{ns:09}");
        let trimmed = frac.trim_end_matches('0');
        format!("{h:02}:{m:02}:{s:02}.{trimmed}")
    }
}

fn format_primitive_dt(dt: time::PrimitiveDateTime) -> String {
    format!(
        "{:04}-{:02}-{:02} {}",
        dt.year(),
        u8::from(dt.month()),
        dt.day(),
        format_time_hms_ns(dt.hour(), dt.minute(), dt.second(), dt.nanosecond())
    )
}

fn tiberius_date_to_time(d: tiberius::time::Date) -> time::Date {
    use tiberius::FromSql;
    time::Date::from_sql(&ColumnData::Date(Some(d)))
        .ok()
        .flatten()
        .unwrap_or_else(|| time::Date::from_calendar_date(1900, time::Month::January, 1).unwrap())
}

fn tiberius_time_to_time(t: tiberius::time::Time) -> time::Time {
    use tiberius::FromSql;
    time::Time::from_sql(&ColumnData::Time(Some(t)))
        .ok()
        .flatten()
        .unwrap_or(time::Time::MIDNIGHT)
}

fn tiberius_datetime_to_time(dt: tiberius::time::DateTime) -> time::PrimitiveDateTime {
    use tiberius::FromSql;
    time::PrimitiveDateTime::from_sql(&ColumnData::DateTime(Some(dt)))
        .ok()
        .flatten()
        .unwrap_or_else(|| {
            time::PrimitiveDateTime::new(
                time::Date::from_calendar_date(1900, time::Month::January, 1).unwrap(),
                time::Time::MIDNIGHT,
            )
        })
}

fn tiberius_smalldatetime_to_time(dt: tiberius::time::SmallDateTime) -> time::PrimitiveDateTime {
    use tiberius::FromSql;
    time::PrimitiveDateTime::from_sql(&ColumnData::SmallDateTime(Some(dt)))
        .ok()
        .flatten()
        .unwrap_or_else(|| {
            time::PrimitiveDateTime::new(
                time::Date::from_calendar_date(1900, time::Month::January, 1).unwrap(),
                time::Time::MIDNIGHT,
            )
        })
}

fn tiberius_datetime2_to_time(dt: tiberius::time::DateTime2) -> time::PrimitiveDateTime {
    use tiberius::FromSql;
    time::PrimitiveDateTime::from_sql(&ColumnData::DateTime2(Some(dt)))
        .ok()
        .flatten()
        .unwrap_or_else(|| {
            time::PrimitiveDateTime::new(
                time::Date::from_calendar_date(1900, time::Month::January, 1).unwrap(),
                time::Time::MIDNIGHT,
            )
        })
}

fn tiberius_datetimeoffset_to_time(dt: tiberius::time::DateTimeOffset) -> time::OffsetDateTime {
    use tiberius::FromSql;
    time::OffsetDateTime::from_sql(&ColumnData::DateTimeOffset(Some(dt)))
        .ok()
        .flatten()
        .unwrap_or(time::OffsetDateTime::UNIX_EPOCH)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn phptype_roundtrip() {
        let encoded = encode_phptype(PHPTYPE_STRING_BASE, ENC_UTF8);
        assert_eq!(decode_phptype(encoded), (PHPTYPE_STRING_BASE, ENC_UTF8));
    }

    #[test]
    fn decimal_formatting_respects_options() {
        let d = Decimal::new(50, 2); // 0.50
        let default_opts = FormatOptions::for_sqlsrv(true, false, -1);
        assert_eq!(format_decimal(d, &default_opts), ".50");

        let with_zero = FormatOptions::for_sqlsrv(true, true, -1);
        assert_eq!(format_decimal(d, &with_zero), "0.50");

        let with_places = FormatOptions::for_sqlsrv(true, true, 4);
        assert_eq!(format_decimal(d, &with_places), "0.5000");

        let neg = Decimal::new(-25, 2); // -0.25
        assert_eq!(format_decimal(neg, &default_opts), "-.25");
        assert_eq!(format_decimal(neg, &with_zero), "-0.25");
    }
}
