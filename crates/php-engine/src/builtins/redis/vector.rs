use super::commands::Reply;
use super::*;
use crate::vm::ops::{Num, is_numeric_str};
use crate::zval::ZStr;

pub(super) fn call(vm: &mut Vm, args: &mut CallArgs, method: &str) -> Zval {
    let object = client(vm);
    let options = with_client(&object, |client| client.options.clone());
    let Some((command, reply)) = build(vm, args, &options, method) else {
        return FALSE;
    };
    request(vm, &object, command, reply)
}

fn warn(vm: &mut Vm, message: impl std::fmt::Display) {
    vm.warn(format!("{}(): {message}", vm.current_function_name()));
}

fn positive(vm: &mut Vm, key: &ZStr, value: Zval) -> Option<i64> {
    if let Zval::Long(value) = value
        && value >= 1
    {
        return Some(value);
    }
    warn(vm, format!("{} must be >= 1", key.to_string_lossy()));
    None
}

fn json_attributes(vm: &mut Vm, value: &Zval) -> Option<Vec<u8>> {
    match value {
        Zval::Str(value) => Some(value.to_vec()),
        Zval::Arr(_) => {
            super::super::json::encode_value(vm, value, super::super::json::OBJECT_AS_ARRAY)
        }
        _ => {
            warn(vm, "SETATTR must be a string or array");
            None
        }
    }
}

fn append_vector(command: &mut Cmd, vector: &crate::array::ArrayHandle, values: bool) {
    if values {
        command.arg("VALUES").arg(vector.len());
        for (_, value) in vector.iter() {
            command.arg(to_double(&value.deref()));
        }
    } else {
        let mut bytes = Vec::with_capacity(vector.len() * size_of::<f32>());
        for (_, value) in vector.iter() {
            bytes.extend_from_slice(&(to_double(&value.deref()) as f32).to_le_bytes());
        }
        command.arg("FP32").arg(bytes);
    }
}

#[derive(Default)]
struct AddOptions {
    reduce: Option<i64>,
    links: Option<i64>,
    ef: Option<i64>,
    cas: bool,
    values: bool,
    quantization: Option<&'static str>,
    attributes: Option<Vec<u8>>,
}

impl AddOptions {
    fn parse(vm: &mut Vm, options: Zval) -> Self {
        let mut result = Self::default();
        let Some(options) = options.as_arr() else {
            return result;
        };
        let options = options.map_entries_owned(|key, value| (key.clone(), value.deref()));
        for (key, value) in options {
            if let Key::Str(key) = key {
                match key.to_ascii_uppercase().as_slice() {
                    b"REDUCE" => result.reduce = positive(vm, &key, value).or(result.reduce),
                    b"M" => result.links = positive(vm, &key, value).or(result.links),
                    b"EF" => result.ef = positive(vm, &key, value).or(result.ef),
                    b"CAS" => result.cas = truthy(&value),
                    b"VALUES" => result.values = truthy(&value),
                    b"SETATTR" => result.attributes = json_attributes(vm, &value),
                    _ => {}
                }
            } else if let Zval::Str(value) = value {
                match value.to_ascii_uppercase().as_slice() {
                    b"VALUES" => result.values = true,
                    b"FP32" => result.values = false,
                    b"NOQUANT" => result.quantization = Some("NOQUANT"),
                    b"Q8" => result.quantization = Some("Q8"),
                    b"BIN" => result.quantization = Some("BIN"),
                    _ => {}
                }
            }
        }
        result
    }
}

#[derive(Default)]
struct SimilarityOptions {
    mode: Option<&'static str>,
    count: Option<i64>,
    ef: Option<i64>,
    filter: Option<ZStr>,
    filter_ef: Option<i64>,
    scores: bool,
    truth: bool,
    no_thread: bool,
}

impl SimilarityOptions {
    fn parse(vm: &mut Vm, options: Zval) -> Option<Self> {
        let mut result = Self::default();
        let Some(options) = options.as_arr() else {
            return Some(result);
        };
        let options = options.map_entries_owned(|key, value| (key.clone(), value.deref()));
        for (key, value) in options {
            if let Key::Str(key) = key {
                match key.to_ascii_uppercase().as_slice() {
                    b"EF" => result.ef = positive(vm, &key, value).or(result.ef),
                    b"COUNT" => result.count = positive(vm, &key, value).or(result.count),
                    b"FILTER-EF" => {
                        result.filter_ef = positive(vm, &key, value).or(result.filter_ef)
                    }
                    b"FILTER" => result.filter = Some(vm.to_zstr(&value)?),
                    b"WITHSCORES" => result.scores = truthy(&value),
                    _ => {}
                }
            } else if let Zval::Str(value) = value {
                match value.to_ascii_uppercase().as_slice() {
                    b"ELE" => result.mode = Some("ELE"),
                    b"FP32" => result.mode = Some("FP32"),
                    b"VALUES" => result.mode = Some("VALUES"),
                    b"WITHSCORES" => result.scores = true,
                    b"TRUTH" => result.truth = true,
                    b"NOTHREAD" => result.no_thread = true,
                    _ => {}
                }
            }
        }
        Some(result)
    }
}

fn build(vm: &mut Vm, args: &CallArgs, options: &Options, method: &str) -> Option<(Cmd, Reply)> {
    let mut command = redis::cmd(method);
    command.arg(options.key(&vm.to_zstr(&arg(args, 0))?));
    let reply = match method {
        "VADD" => {
            let vector = arg(args, 1);
            let vector = vector.as_arr()?;
            if vector.is_empty() {
                warn(vm, "At least one vector element is required");
                return None;
            }
            let flags = AddOptions::parse(vm, arg(args, 3));
            if let Some(reduce) = flags.reduce {
                command.arg("REDUCE").arg(reduce);
            }
            append_vector(&mut command, vector, flags.values);
            command.arg(options.pack(vm, &arg(args, 2))?);
            if flags.cas {
                command.arg("CAS");
            }
            if let Some(quantization) = flags.quantization {
                command.arg(quantization);
            }
            if let Some(ef) = flags.ef {
                command.arg("EF").arg(ef);
            }
            if let Some(attributes) = flags.attributes {
                command.arg("SETATTR").arg(attributes);
            }
            if let Some(links) = flags.links {
                command.arg("M").arg(links);
            }
            Reply::Count
        }
        "VSIM" => {
            let member = arg(args, 1);
            let flags = SimilarityOptions::parse(vm, arg(args, 2))?;
            let mode = flags.mode.unwrap_or_else(|| {
                if member.as_arr().is_some_and(|vector| {
                    vector.iter().all(|(_, component)| {
                        matches!(component.deref(), Zval::Long(_) | Zval::Double(_))
                    })
                }) {
                    "FP32"
                } else {
                    "ELE"
                }
            });
            if mode == "ELE" {
                command.arg("ELE").arg(options.pack(vm, &member)?);
            } else if let Some(vector) = member.as_arr() {
                append_vector(&mut command, vector, mode == "VALUES");
            } else {
                warn(vm, "member must be an array when not querying in ELE mode");
                return None;
            }
            if flags.scores {
                command.arg("WITHSCORES");
            }
            for (name, value) in [("COUNT", flags.count), ("EF", flags.ef)] {
                if let Some(value) = value {
                    command.arg(name).arg(value);
                }
            }
            if let Some(filter) = flags.filter {
                command.arg("FILTER").arg(filter.as_bytes());
            }
            if let Some(ef) = flags.filter_ef {
                command.arg("FILTER-EF").arg(ef);
            }
            if flags.truth {
                command.arg("TRUTH");
            }
            if flags.no_thread {
                command.arg("NOTHREAD");
            }
            if flags.scores {
                Reply::Scores
            } else {
                Reply::DataList
            }
        }
        "VRANGE" => {
            command.arg(vm.to_zstr(&arg(args, 1))?.as_bytes());
            command.arg(vm.to_zstr(&arg(args, 2))?.as_bytes());
            let count = to_long(&arg(args, 3));
            if count >= 0 {
                command.arg(count);
            }
            Reply::Strings
        }
        "VRANDMEMBER" => {
            if vm.frames.last().is_some_and(|frame| frame.num_args >= 2) {
                command.arg(to_long(&arg(args, 1)));
                Reply::DataList
            } else {
                Reply::Data
            }
        }
        "VINFO" => Reply::VectorInfo,
        _ => {
            command.arg(options.pack(vm, &arg(args, 1))?);
            match method {
                "VEMB" => {
                    if truthy(&arg(args, 2)) {
                        command.arg("RAW");
                    }
                    Reply::VectorEmbedding
                }
                "VLINKS" => {
                    let scores = truthy(&arg(args, 2));
                    if scores {
                        command.arg("WITHSCORES");
                    }
                    Reply::VectorLinks(scores)
                }
                "VGETATTR" => {
                    let raw = vm.frames.last().is_some_and(|frame| frame.num_args >= 3)
                        && truthy(&arg(args, 2));
                    Reply::VectorAttributes(!raw)
                }
                "VSETATTR" => {
                    let attributes = json_attributes(vm, &arg(args, 2))?;
                    command.arg(attributes);
                    Reply::Count
                }
                _ => unreachable!(),
            }
        }
    };
    Some((command, reply))
}

pub(super) fn info(values: Vec<Value>) -> Option<Zval> {
    let mut data = ZArray::new();
    let mut values = values.into_iter();
    while let Some(key) = values.next() {
        let Value::SimpleString(key) = key else {
            return None;
        };
        let value = match values.next()? {
            Value::SimpleString(value) => Zval::from(value.as_str()),
            Value::Int(value) => Zval::Long(value),
            _ => return None,
        };
        data.set(Key::from_bytes(key.as_bytes()), value);
    }
    Some(data.into())
}

pub(super) fn embedding(values: Vec<Value>) -> Option<Zval> {
    if values.is_empty() {
        return None;
    }
    let data = values
        .into_iter()
        .map(|value| match value {
            Value::BulkString(bytes) => {
                match is_numeric_str(&bytes, false).map(|parsed| parsed.num) {
                    Some(Num::Double(value)) => Some(Zval::Double(value)),
                    _ => Some(Zval::from(bytes)),
                }
            }
            Value::SimpleString(value) => Some(Zval::from(value.as_str())),
            _ => None,
        })
        .collect::<Option<Vec<_>>>()?;
    Some(list(data))
}

pub(super) fn attributes(vm: &mut Vm, bytes: Vec<u8>, decode: bool) -> Zval {
    if bytes.is_empty() {
        return FALSE;
    }
    if decode {
        match super::super::json::decode(vm, &bytes, super::super::json::OBJECT_AS_ARRAY, 512, true)
        {
            Ok(value) => return value,
            Err(_) => warn(vm, "Failed to deserialize attributes"),
        }
    }
    Zval::from(bytes)
}
