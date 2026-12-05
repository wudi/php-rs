use redis::{Cmd, Value};

use crate::array::{Key, ZArray};
use crate::vm::ops::{Num, is_numeric_str, to_long};
use crate::zval::ZStr;

use super::*;

pub(super) enum Reply {
    Raw,
    RawNullable,
    RawArray,
    Bulk,
    Status,
    Bool,
    Count,
    Data,
    DataWithMetadata,
    DataList,
    Strings,
    Pairs,
    Hash,
    HashFields(Vec<Vec<u8>>),
    Info,
    Scores,
    CoercedScores,
    Floats,
    Float,
    Type,
    StreamEntries,
    StreamReads,
    StreamAutoClaim,
    StreamInfo,
    GeoSearch,
    GeoPositions,
    ClusterGeoHash,
    BlockingPop,
    MultiPop(bool),
    ListPosition,
    VectorInfo,
    VectorEmbedding,
    VectorLinks(bool),
    VectorAttributes(bool),
    AclLog,
    Function,
    Failure,
    ClientInfo(bool),
    Set,
    Select(i64),
    Watch(bool),
}

impl Reply {
    pub(super) fn decode(self, vm: &mut Vm, options: &Options, value: Value) -> Zval {
        match (self, value) {
            (Self::RawNullable, Value::Nil) => Zval::Null,
            (Self::RawArray, Value::Nil) if options.null_multibulk => Zval::Null,
            (Self::RawArray, Value::Nil) => Zval::new_arr(),
            (Self::RawNullable | Self::RawArray, value) => Self::Raw.decode(vm, options, value),
            (
                Self::Status | Self::Select(_) | Self::Watch(_),
                Value::Okay | Value::SimpleString(_),
            ) => Zval::Bool(true),
            (Self::Bool, Value::Int(int)) => Zval::Bool(int != 0),
            (Self::Count, Value::Int(int)) => Zval::Long(int),
            (Self::ListPosition, Value::Int(int)) => Zval::Long(int),
            (Self::Data | Self::Set, Value::BulkString(bytes)) => options.unpack(vm, bytes),
            (Self::DataWithMetadata, value) => {
                let (decoded, length) = match value {
                    Value::BulkString(bytes) => {
                        let length = bytes.len() as i64;
                        (options.unpack(vm, bytes), length)
                    }
                    _ => (FALSE, -1),
                };
                let mut metadata = ZArray::new();
                metadata.set(Key::from_bytes(b"length"), Zval::Long(length));
                list(vec![decoded, metadata.into()])
            }
            (Self::Set, Value::Okay) => Zval::Bool(true),
            (Self::Data | Self::DataList, Value::Array(values)) => list(
                values
                    .into_iter()
                    .map(|value| Self::Data.decode(vm, options, value))
                    .collect(),
            ),
            (Self::Strings, Value::Array(values)) => list(
                values
                    .into_iter()
                    .map(|value| Self::Raw.decode(vm, options, value))
                    .collect(),
            ),
            (Self::Floats, Value::Array(values)) => list(
                values
                    .into_iter()
                    .map(|value| Self::Float.decode(vm, options, value))
                    .collect(),
            ),
            (
                kind @ (Self::Pairs | Self::Hash | Self::Scores | Self::CoercedScores),
                Value::Array(values),
            ) => {
                let mut out = ZArray::new();
                let mut values = values.into_iter();
                while let Some(key) = values.next() {
                    let Some(value) = values.next() else { break };
                    let key = match key {
                        Value::BulkString(bytes)
                            if matches!(kind, Self::Scores | Self::CoercedScores) =>
                        {
                            match options.unpack(vm, bytes.clone()) {
                                Zval::Str(key) => key.to_vec(),
                                _ => bytes,
                            }
                        }
                        key => {
                            let key = Self::Raw.decode(vm, options, key);
                            vm.zval_to_bytes_silent(&key)
                        }
                    };
                    let value = match kind {
                        Self::Hash => Self::Data.decode(vm, options, value),
                        Self::Scores => Self::Float.decode(vm, options, value),
                        Self::CoercedScores => {
                            let value = Self::Raw.decode(vm, options, value);
                            Zval::Double(to_double(&value))
                        }
                        _ => Self::Raw.decode(vm, options, value),
                    };
                    out.set(Key::from_bytes(&key), value);
                }
                out.into()
            }
            (Self::HashFields(fields), Value::Array(values)) if fields.len() == values.len() => {
                let mut out = ZArray::new();
                for (key, value) in fields.into_iter().zip(values) {
                    out.set(Key::from_bytes(&key), Self::Data.decode(vm, options, value));
                }
                out.into()
            }
            (Self::Info, Value::BulkString(bytes)) => {
                let mut out = ZArray::new();
                for line in bytes.split(|&byte| byte == b'\n' || byte == b'\r') {
                    if line.is_empty() || line.starts_with(b"#") {
                        continue;
                    }
                    if let Some(index) = line.iter().position(|&byte| byte == b':') {
                        let (key, value) = (&line[..index], &line[index + 1..]);
                        let value = match is_numeric_str(value, false).map(|parsed| parsed.num) {
                            Some(Num::Long(value)) => Zval::Long(value),
                            Some(Num::Double(value)) => Zval::Double(value),
                            None => Zval::from(value),
                        };
                        out.set(Key::from_bytes(key), value);
                    } else {
                        out.push(Zval::from(line));
                    }
                }
                out.into()
            }
            (Self::Float, Value::BulkString(bytes)) => std::str::from_utf8(&bytes)
                .ok()
                .and_then(|value| value.parse::<f64>().ok())
                .map_or(FALSE, Zval::Double),
            (Self::Type, Value::SimpleString(value)) => Zval::Long(match value.as_str() {
                "string" => 1,
                "set" => 2,
                "list" => 3,
                "zset" => 4,
                "hash" => 5,
                "stream" => 6,
                "vectorset" => 7,
                _ => 0,
            }),
            (Self::StreamEntries, Value::Array(values)) => {
                streams::entries(vm, options, values).unwrap_or(FALSE)
            }
            (Self::StreamReads, Value::Array(values)) => {
                streams::reads(vm, options, values).unwrap_or(FALSE)
            }
            (Self::StreamAutoClaim, Value::Array(values)) => {
                streams::autoclaim(vm, options, values).unwrap_or(FALSE)
            }
            (Self::StreamInfo, Value::Array(values)) => streams::info(values).unwrap_or(FALSE),
            (Self::GeoSearch, Value::Array(values)) => {
                geo::search_result(vm, options, values).unwrap_or(FALSE)
            }
            (Self::GeoPositions, Value::Array(values)) => list(
                values
                    .into_iter()
                    .map(|value| match value {
                        Value::Nil if !options.null_multibulk => Zval::new_arr(),
                        Value::Nil => Zval::Null,
                        value => Self::Raw.decode(vm, options, value),
                    })
                    .collect(),
            ),
            (Self::ClusterGeoHash, Value::Array(values))
                if !values.iter().any(|value| matches!(value, Value::Nil)) =>
            {
                Self::Strings.decode(vm, options, Value::Array(values))
            }
            (Self::StreamReads, Value::Nil) if options.null_multibulk => Zval::Null,
            (Self::StreamEntries | Self::StreamReads, Value::Nil) => Zval::new_arr(),
            (Self::BlockingPop | Self::MultiPop(_) | Self::ListPosition, Value::Nil)
                if options.null_multibulk =>
            {
                Zval::Null
            }
            (Self::BlockingPop, Value::Nil) => Zval::new_arr(),
            (Self::BlockingPop, Value::Array(values)) => {
                Self::DataList.decode(vm, options, Value::Array(values))
            }
            (Self::ListPosition, Value::Array(values)) => {
                Self::Strings.decode(vm, options, Value::Array(values))
            }
            (Self::MultiPop(sorted_set), Value::Array(values)) => {
                pop::multi_reply(vm, options, sorted_set, values).unwrap_or(FALSE)
            }
            (Self::VectorInfo, Value::Array(values)) => vector::info(values).unwrap_or(FALSE),
            (Self::VectorEmbedding, Value::Array(values)) => {
                vector::embedding(values).unwrap_or(FALSE)
            }
            (Self::VectorLinks(scores), Value::Array(values)) => list(
                values
                    .into_iter()
                    .map(|value| {
                        let kind = if scores { Self::Scores } else { Self::DataList };
                        kind.decode(vm, options, value)
                    })
                    .collect(),
            ),
            (Self::VectorAttributes(decode), Value::BulkString(bytes)) => {
                vector::attributes(vm, bytes, decode)
            }
            (Self::AclLog, Value::Array(entries)) => list(
                entries
                    .into_iter()
                    .map(|entry| Self::Pairs.decode(vm, options, entry))
                    .collect(),
            ),
            (Self::Function, Value::Array(values)) => {
                admin::decode_function(vm, options, values).unwrap_or(FALSE)
            }
            (Self::Failure, _) => Zval::Null,
            (Self::ClientInfo(list), Value::BulkString(bytes)) => {
                admin::decode_client(&bytes, list)
            }
            (Self::Raw, Value::Array(values)) => list(
                values
                    .into_iter()
                    .map(|value| Self::Raw.decode(vm, options, value))
                    .collect(),
            ),
            (Self::Raw, Value::Int(int)) => Zval::Long(int),
            (Self::Raw | Self::Bulk, Value::BulkString(bytes)) => Zval::from(bytes),
            (Self::Raw, Value::SimpleString(text)) if options.reply_literal => {
                Zval::from(text.as_str())
            }
            (Self::Raw, Value::Okay) if options.reply_literal => Zval::from("OK"),
            (Self::Raw, Value::SimpleString(_) | Value::Okay) => Zval::Bool(true),
            (Self::Raw, Value::Double(value)) => Zval::Double(value),
            (Self::Raw, Value::Boolean(value)) => Zval::Bool(value),
            (Self::Strings | Self::DataList | Self::GeoSearch | Self::GeoPositions, Value::Nil)
                if options.null_multibulk =>
            {
                Zval::Null
            }
            (_, Value::ServerError(error)) => {
                with_client(&client(vm), |client| {
                    client.last_error = Some(server_error(&error))
                });
                FALSE
            }
            _ => FALSE,
        }
    }
}

fn array_values(value: &Zval) -> Option<Vec<Zval>> {
    Some(
        value
            .as_arr()?
            .iter()
            .map(|(_, value)| value.deref())
            .collect(),
    )
}

pub(super) fn raw_reply(command: &Zval) -> Reply {
    if let Zval::Str(command) = command
        && matches!(
            command.as_bytes().to_ascii_uppercase().as_slice(),
            b"BLPOP"
                | b"BRPOP"
                | b"BZPOPMIN"
                | b"BZPOPMAX"
                | b"LMPOP"
                | b"BLMPOP"
                | b"ZMPOP"
                | b"BZMPOP"
                | b"XREAD"
                | b"XREADGROUP"
        )
    {
        return Reply::RawArray;
    }
    Reply::Raw
}

fn add(vm: &mut Vm, options: &Options, command: &mut Cmd, kind: u8, value: &Zval) -> Option<()> {
    let bytes = match kind {
        b'v' => options.pack(vm, value)?,
        b'k' => options.key(&vm.to_zstr(value)?),
        b's' => vm.to_zstr(value)?.to_vec(),
        b'b' => vec![b'0' + u8::from(truthy(value))],
        _ => unreachable!(),
    };
    command.arg(bytes);
    Some(())
}

/// Lowercase argument specifiers map each positional parameter. An uppercase
/// specifier repeats the conversion for all remaining arguments, including
/// the single-array calling form where the method accepts it.
pub(super) fn simple(
    vm: &mut Vm,
    args: &mut CallArgs,
    name: &str,
    spec: &str,
    reply: Reply,
) -> Zval {
    let object = client(vm);
    let options = with_client(&object, |client| client.options.clone());
    let mut command = redis::cmd(name);
    if matches!(name, "EXPIRE" | "EXPIREAT" | "PEXPIRE" | "PEXPIREAT")
        && let Zval::Str(mode) = arg(args, 2)
        && !matches!(
            mode.as_bytes().to_ascii_uppercase().as_slice(),
            b"NX" | b"XX" | b"LT" | b"GT"
        )
    {
        vm.warn(format!(
            "{}(): Unknown expiration modifier '{}'",
            vm.current_function_name(),
            mode.to_string_lossy()
        ));
        return FALSE;
    }
    for (position, kind) in spec.bytes().enumerate() {
        let value = arg(args, position);
        if !has_arg(args, position) {
            if position == 1 && matches!(name, "INCRBY" | "DECRBY") {
                command.arg(1);
            }
            break;
        }
        if kind == b's'
            && (value.is_null()
                || (position == 1
                    && (matches!(name, "LPOP" | "RPOP") && to_long(&value) == 0
                        || matches!(name, "SPOP" | "SRANDMEMBER")
                            && vm.frames.last().is_some_and(|frame| frame.num_args < 2))))
        {
            break;
        }
        if kind.is_ascii_uppercase() {
            let first = arg(args, position);
            let values = if matches!(name, "MGET" | "PFADD" | "XDEL")
                || (kind == b'K' && args.len() == position + 1)
            {
                array_values(&first)
            } else {
                None
            };
            let values = values.unwrap_or_else(|| {
                args.slice(position..)
                    .iter()
                    .map(|arg| arg.deref())
                    .collect()
            });
            if values.is_empty() {
                return FALSE;
            }
            for value in values {
                if add(
                    vm,
                    &options,
                    &mut command,
                    kind.to_ascii_lowercase(),
                    &value,
                )
                .is_none()
                {
                    return FALSE;
                }
            }
            break;
        }
        if add(vm, &options, &mut command, kind, &arg(args, position)).is_none() {
            return FALSE;
        }
    }
    request(vm, &object, command, reply)
}

fn set_arguments(
    vm: &mut Vm,
    options: &Options,
    args: &mut CallArgs,
    command: &mut Cmd,
) -> Option<()> {
    let set_options = arg(args, 2);
    let ttl = |vm: &mut Vm, value: &Zval| {
        let value_as_long = match value {
            Zval::Long(_) | Zval::Double(_) => Some(to_long(value)),
            Zval::Str(value) => is_numeric_str(value, false).map(|number| match number.num {
                Num::Long(value) => value,
                Num::Double(value) => value as i64,
            }),
            _ => None,
        };
        let value_as_long = value_as_long.filter(|ttl| *ttl > 0);
        if value_as_long.is_none() {
            vm.warn(format!(
                "{}(): {} passed as EXPIRY is invalid (must be an int, float, or numeric string >= 1)",
                vm.current_function_name(), value.type_name()
            ));
        }
        value_as_long
    };
    let (mut expires, mut conditional, mut equals, mut get, mut keep_ttl) =
        (None, None, None, false, false);
    if let Some(entries) = set_options.as_arr() {
        for (key, value) in entries.iter() {
            let value = value.deref();
            let named = if let Key::Str(name) = &*key {
                name.as_bytes().to_ascii_uppercase()
            } else {
                Vec::new()
            };
            match named.as_slice() {
                b"EX" | b"PX" | b"EXAT" | b"PXAT" => expires = Some((named, ttl(vm, &value)?)),
                b"IFEQ" => equals = Some(value),
                _ => {
                    if let Zval::Str(value) = value {
                        let value = value.as_bytes().to_ascii_uppercase();
                        match value.as_slice() {
                            b"NX" | b"XX" => conditional = Some(value),
                            b"GET" => get = true,
                            b"KEEPTTL" => keep_ttl = true,
                            _ => {}
                        }
                    }
                }
            }
        }
    } else if !set_options.is_null() {
        let expiry = ttl(vm, &set_options)?;
        *command = redis::cmd("SETEX");
        add(vm, options, command, b'k', &arg(args, 0))?;
        command.arg(expiry);
        return add(vm, options, command, b'v', &arg(args, 1));
    }
    if expires.is_some() && keep_ttl {
        vm.warn(format!(
            "{}(): KEEPTTL can't be combined with EX or PX option",
            vm.current_function_name()
        ));
        return None;
    }
    if conditional.is_some() && equals.is_some() {
        vm.warn(format!(
            "{}(): IFEQ can't be combined with NX or XX option",
            vm.current_function_name()
        ));
        return None;
    }
    add(vm, options, command, b'k', &arg(args, 0))?;
    add(vm, options, command, b'v', &arg(args, 1))?;
    if let Some(equals) = equals {
        command.arg("IFEQ").arg(vm.to_zstr(&equals)?.as_bytes());
    } else if let Some(conditional) = conditional {
        command.arg(conditional);
    }
    if get {
        command.arg("GET");
    }
    if let Some((kind, value)) = expires {
        command.arg(kind).arg(value);
    } else if keep_ttl {
        command.arg("KEEPTTL");
    }
    Some(())
}

fn map_arguments(
    vm: &mut Vm,
    options: &Options,
    value: &Zval,
    command: &mut Cmd,
    hash_fields: bool,
) -> Option<()> {
    let entries = value
        .as_arr()?
        .iter()
        .map(|(key, value)| ((*key).clone(), value.deref()))
        .collect::<Vec<_>>();
    if entries.is_empty() {
        return None;
    }
    for (key, value) in entries.iter() {
        add(
            vm,
            options,
            command,
            if hash_fields { b's' } else { b'k' },
            &key.to_zval(),
        )?;
        add(vm, options, command, b'v', &value.deref())?;
    }
    Some(())
}

pub(super) fn dispatch(vm: &mut Vm, args: &mut CallArgs, method: &str) -> Zval {
    let object = client(vm);
    let (options, cluster) = with_client(&object, |client| {
        (client.options.clone(), client.cluster.is_some())
    });
    let Some((command, mut reply)) = build(vm, args, method, &options, cluster) else {
        return FALSE;
    };
    if method == "MSETNX" && cluster {
        reply = Reply::Strings;
    }
    request(vm, &object, command, reply)
}

pub(super) fn auth(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let auth = auth_parts(vm, &arg(args, 0));
    if !matches!(auth.len(), 1 | 2) {
        return FALSE;
    }
    let object = client(vm);
    if !ensure_connection(vm, &object) {
        return FALSE;
    }
    let mut command = redis::cmd("AUTH");
    command.arg(&auth);
    with_client(&object, |client| {
        if let Some(connection) = &mut client.connection {
            connection.lease = None;
        }
        client.settings.auth = auth;
    });
    request(vm, &object, command, Reply::Status)
}

fn build(
    vm: &mut Vm,
    args: &mut CallArgs,
    method: &str,
    options: &Options,
    clustered: bool,
) -> Option<(Cmd, Reply)> {
    let mut command = redis::cmd(method);
    let reply = match method {
        "HMGET" => {
            add(vm, options, &mut command, b'k', &arg(args, 0))?;
            let fields = arg(args, 1);
            let fields = fields.as_arr()?;
            if fields.is_empty() {
                return None;
            }
            let names = hash_fields::names(fields);
            if names.is_empty() {
                vm.warn(format!(
                    "{}(): No valid fields provided",
                    vm.current_function_name()
                ));
                return None;
            }
            for name in &names {
                command.arg(name);
            }
            Reply::HashFields(names)
        }
        "HRANDFIELD" | "ZRANDMEMBER" => {
            add(vm, options, &mut command, b'k', &arg(args, 0))?;
            let hash = method == "HRANDFIELD";
            let detail_flag = if hash {
                b"WITHVALUES".as_slice()
            } else {
                b"WITHSCORES"
            };
            let mut count = 0;
            let mut detail = false;
            if let Some(entries) = arg(args, 1).as_arr() {
                for (key, value) in entries.iter() {
                    let value = value.deref();
                    match &*key {
                        Key::Str(key) if key.eq_ignore_ascii_case(b"COUNT") => {
                            count = to_long(&value)
                        }
                        Key::Str(key) if key.eq_ignore_ascii_case(detail_flag) => {
                            detail = truthy(&value)
                        }
                        Key::Int(_)
                            if hash
                                && matches!(&value, Zval::Str(value) if value.eq_ignore_ascii_case(detail_flag)) =>
                        {
                            detail = true
                        }
                        _ => {}
                    }
                }
            }
            if hash && detail && count == 0 {
                count = 1;
            }
            if count != 0 {
                command.arg(count);
            }
            if detail {
                command.arg(detail_flag);
                if hash {
                    if clustered {
                        Reply::CoercedScores
                    } else {
                        Reply::Pairs
                    }
                } else {
                    Reply::Scores
                }
            } else if count != 0 {
                if hash {
                    Reply::Strings
                } else {
                    Reply::DataList
                }
            } else {
                Reply::Data
            }
        }
        "SADDARRAY" => {
            command = redis::cmd("SADD");
            add(vm, options, &mut command, b'k', &arg(args, 0))?;
            let values = array_values(&arg(args, 1))?;
            for value in values {
                add(vm, options, &mut command, b'v', &value)?;
            }
            Reply::Count
        }
        "LREM" => {
            add(vm, options, &mut command, b'k', &arg(args, 0))?;
            command.arg(to_long(&arg(args, 2)));
            add(vm, options, &mut command, b'v', &arg(args, 1))?;
            Reply::Count
        }
        "BITCOUNT" => {
            add(vm, options, &mut command, b'k', &arg(args, 0))?;
            if has_arg(args, 1) || has_arg(args, 2) || truthy(&arg(args, 3)) {
                command
                    .arg(to_long(&arg(args, 1)))
                    .arg(if has_arg(args, 2) {
                        to_long(&arg(args, 2))
                    } else {
                        -1
                    });
                if truthy(&arg(args, 3)) {
                    command.arg("BIT");
                }
            }
            Reply::Count
        }
        "BITPOS" => {
            add(vm, options, &mut command, b'k', &arg(args, 0))?;
            command.arg(i64::from(truthy(&arg(args, 1))));
            if vm.frames.last().is_some_and(|frame| frame.num_args > 2) {
                command
                    .arg(to_long(&arg(args, 2)))
                    .arg(to_long(&arg(args, 3)));
                if truthy(&arg(args, 4)) {
                    command.arg("BIT");
                }
            }
            Reply::Count
        }
        "BITOP" => {
            add(vm, options, &mut command, b's', &arg(args, 0))?;
            for value in args.slice(1..).iter() {
                add(vm, options, &mut command, b'k', &value.deref())?;
            }
            Reply::Count
        }
        "COPY" => {
            add(vm, options, &mut command, b'k', &arg(args, 0))?;
            add(vm, options, &mut command, b'k', &arg(args, 1))?;
            let mut database = -1;
            let mut replace = false;
            if let Some(entries) = arg(args, 2).as_arr() {
                for (key, value) in entries.iter() {
                    if let Key::Str(key) = &*key {
                        if key.eq_ignore_ascii_case(b"DB") {
                            database = to_long(&value.deref());
                        } else if key.eq_ignore_ascii_case(b"REPLACE") {
                            replace = truthy(&value.deref());
                        }
                    }
                }
            }
            if clustered && database != -1 {
                vm.warn("RedisCluster::copy(): Can't copy to a specific DB in cluster mode");
                return None;
            }
            if database >= 0 {
                command.arg("DB").arg(database);
            }
            if replace {
                command.arg("REPLACE");
            }
            Reply::Bool
        }
        "OBJECT" => {
            let operation = vm.to_zstr(&arg(args, 0))?;
            let reply = match operation.to_ascii_uppercase().as_slice() {
                b"REFCOUNT" | b"IDLETIME" => Reply::Count,
                b"ENCODING" => Reply::Bulk,
                _ => {
                    vm.warn(format!(
                        "{}(): Invalid subcommand sent to OBJECT",
                        vm.current_function_name()
                    ));
                    return None;
                }
            };
            command.arg(operation.as_bytes());
            add(vm, options, &mut command, b'k', &arg(args, 1))?;
            reply
        }
        "LCS" => {
            add(vm, options, &mut command, b'k', &arg(args, 0))?;
            add(vm, options, &mut command, b'k', &arg(args, 1))?;
            let mut result = None;
            let mut match_length = false;
            let mut min_length = 0;
            if let Some(entries) = arg(args, 2).as_arr() {
                let entries = entries.map_entries_owned(|key, value| (key.clone(), value.deref()));
                for (key, value) in entries {
                    match key {
                        Key::Str(key) if key.eq_ignore_ascii_case(b"MINMATCHLEN") => {
                            min_length = to_long(&value)
                        }
                        Key::Str(key) => vm.warn(format!(
                            "{}(): Unknown LCS option '{}'",
                            vm.current_function_name(),
                            key.to_string_lossy()
                        )),
                        Key::Int(_) => {
                            if let Zval::Str(value) = value {
                                match value.to_ascii_uppercase().as_slice() {
                                    b"LEN" => result = Some("LEN"),
                                    b"IDX" => result = Some("IDX"),
                                    b"WITHMATCHLEN" => match_length = true,
                                    _ => {}
                                }
                            }
                        }
                    }
                }
            }
            if let Some(result) = result {
                command.arg(result);
            }
            if match_length {
                command.arg("WITHMATCHLEN");
            }
            if min_length != 0 {
                command.arg("MINMATCHLEN").arg(min_length);
            }
            Reply::Raw
        }
        "RESTORE" => {
            add(vm, options, &mut command, b'k', &arg(args, 0))?;
            command.arg(to_long(&arg(args, 1)));
            add(vm, options, &mut command, b's', &arg(args, 2))?;
            restore_options(vm, &mut command, arg(args, 3));
            Reply::Status
        }
        "SINTERCARD" | "ZINTERCARD" => {
            let keys = array_values(&arg(args, 0))?;
            if keys.is_empty() {
                vm.warn(format!(
                    "{}(): Must pass at least one key",
                    vm.current_function_name()
                ));
                return None;
            }
            let limit = to_long(&arg(args, 1));
            if limit < 0 && vm.frames.last().is_some_and(|frame| frame.num_args >= 2) {
                vm.warn(format!(
                    "{}(): LIMIT cannot be negative",
                    vm.current_function_name()
                ));
                return None;
            }
            command.arg(keys.len());
            for key in keys {
                add(vm, options, &mut command, b'k', &key)?;
            }
            if limit > 0 {
                command.arg("LIMIT").arg(limit);
            }
            Reply::Count
        }
        "GETEX" => {
            add(vm, options, &mut command, b'k', &arg(args, 0))?;
            let mut expiry = None;
            let mut persist = false;
            if let Some(set_options) = arg(args, 1).as_arr() {
                for (key, value) in set_options.iter() {
                    if let Key::Str(key) = &*key {
                        let keyword = key.to_ascii_uppercase();
                        if matches!(keyword.as_slice(), b"EX" | b"PX" | b"EXAT" | b"PXAT") {
                            expiry = Some((keyword, to_long(&value.deref())));
                            persist = false;
                        } else if keyword == b"PERSIST" {
                            expiry = None;
                            persist = truthy(&value.deref());
                        }
                    } else if vm
                        .zval_to_bytes_silent(&value.deref())
                        .eq_ignore_ascii_case(b"PERSIST")
                    {
                        expiry = None;
                        persist = true;
                    }
                }
            }
            if let Some((keyword, expiry)) = expiry {
                if expiry < 1 {
                    vm.warn("Redis::getEx(): EXPIRE can't be < 1");
                    return None;
                }
                command.arg(keyword).arg(expiry);
            } else if persist {
                command.arg("PERSIST");
            }
            Reply::Data
        }
        "CONFIG" => {
            let operation = vm.to_zstr(&arg(args, 0))?.to_ascii_uppercase();
            command.arg(&operation);
            let value = arg(args, 1);
            if let Some(settings) = value.as_arr() {
                for (key, value) in settings.iter() {
                    if operation == b"SET" {
                        add(vm, options, &mut command, b's', &key.to_zval())?;
                    }
                    add(vm, options, &mut command, b's', &value.deref())?;
                }
            } else if !value.is_null() {
                add(vm, options, &mut command, b's', &value)?;
                if !arg(args, 2).is_null() {
                    add(vm, options, &mut command, b's', &arg(args, 2))?;
                }
            }
            if operation == b"GET" {
                Reply::Pairs
            } else {
                Reply::Status
            }
        }
        "SET" => {
            set_arguments(vm, options, args, &mut command)?;
            Reply::Set
        }
        "MSET" | "MSETNX" | "HMSET" => {
            let hash = method == "HMSET";
            if hash {
                add(vm, options, &mut command, b'k', &arg(args, 0))?;
            }
            map_arguments(
                vm,
                options,
                &arg(args, usize::from(hash)),
                &mut command,
                hash,
            )?;
            if method == "MSETNX" {
                Reply::Bool
            } else {
                Reply::Status
            }
        }
        "HSET" => {
            add(vm, options, &mut command, b'k', &arg(args, 0))?;
            if let value @ Zval::Arr(_) = arg(args, 1) {
                map_arguments(vm, options, &value, &mut command, true)?;
            } else {
                for (index, value) in args.slice(1..).iter().enumerate() {
                    add(
                        vm,
                        options,
                        &mut command,
                        if index % 2 == 0 { b's' } else { b'v' },
                        &value.deref(),
                    )?;
                }
            }
            Reply::Count
        }
        "PING" => {
            if has_arg(args, 0) && !arg(args, 0).is_null() {
                add(vm, options, &mut command, b's', &arg(args, 0))?;
                Reply::Data
            } else {
                Reply::Status
            }
        }
        "SCRIPT" => {
            script_arguments(vm, args, &mut command)?;
            Reply::Raw
        }
        "RAWCOMMAND" => {
            command = Cmd::new();
            for value in args.iter() {
                add(vm, options, &mut command, b's', &value.deref())?;
            }
            raw_reply(&arg(args, 0))
        }
        "SELECT" => {
            let db = to_long(&arg(args, 0));
            command.arg(db);
            Reply::Select(db)
        }
        "FLUSHDB" | "FLUSHALL" => {
            if !arg(args, 0).is_null() {
                command.arg(if truthy(&arg(args, 0)) {
                    "SYNC"
                } else {
                    "ASYNC"
                });
            }
            Reply::Status
        }
        "FCALL" | "FCALL_RO" => {
            add(vm, options, &mut command, b's', &arg(args, 0))?;
            let keys = array_values(&arg(args, 1)).unwrap_or_default();
            command.arg(keys.len());
            for key in keys {
                add(vm, options, &mut command, b'k', &key)?;
            }
            for value in array_values(&arg(args, 2)).unwrap_or_default() {
                add(vm, options, &mut command, b'v', &value)?;
            }
            Reply::Raw
        }
        "EVAL" | "EVALSHA" | "EVAL_RO" | "EVALSHA_RO" => {
            add(vm, options, &mut command, b's', &arg(args, 0))?;
            let values = array_values(&arg(args, 1)).unwrap_or_default();
            let num_keys = to_long(&arg(args, 2));
            command.arg(num_keys);
            for (index, value) in values.iter().enumerate() {
                let kind = if (index as i64) < num_keys {
                    b'k'
                } else {
                    b's'
                };
                add(vm, options, &mut command, kind, value)?;
            }
            if clustered {
                Reply::RawNullable
            } else {
                Reply::Raw
            }
        }
        "ZADD" => {
            add(vm, options, &mut command, b'k', &arg(args, 0))?;
            let flags = array_values(&arg(args, 1));
            let mut increment = false;
            if let Some(flags) = &flags {
                for flag in flags {
                    let value = vm.zval_to_bytes_silent(flag).to_ascii_uppercase();
                    increment |= value == b"INCR";
                    command.arg(value);
                }
            }
            for (index, value) in args
                .slice(1 + usize::from(flags.is_some())..)
                .iter()
                .enumerate()
            {
                add(
                    vm,
                    options,
                    &mut command,
                    if index % 2 == 0 { b's' } else { b'v' },
                    &value.deref(),
                )?;
            }
            if increment {
                Reply::Float
            } else {
                Reply::Count
            }
        }
        "ZRANGE" | "ZREVRANGE" | "ZRANGEBYSCORE" | "ZREVRANGEBYSCORE" => {
            add(vm, options, &mut command, b'k', &arg(args, 0))?;
            add(vm, options, &mut command, b's', &arg(args, 1))?;
            add(vm, options, &mut command, b's', &arg(args, 2))?;
            zrange_options(vm, &mut command, &arg(args, 3))
        }
        "ZRANGESTORE" => {
            add(vm, options, &mut command, b'k', &arg(args, 0))?;
            add(vm, options, &mut command, b'k', &arg(args, 1))?;
            add(vm, options, &mut command, b's', &arg(args, 2))?;
            add(vm, options, &mut command, b's', &arg(args, 3))?;
            zrange_options(vm, &mut command, &arg(args, 4));
            Reply::Count
        }
        "ZRANGEBYLEX" | "ZREVRANGEBYLEX" => {
            let provided = vm
                .frames
                .last()
                .map_or(args.len(), |frame| frame.num_args as usize);
            if !matches!(provided, 3 | 5) {
                vm.warn(format!(
                    "{}(): Must pass either 3 or 5 arguments",
                    vm.current_function_name()
                ));
                return None;
            }
            add(vm, options, &mut command, b'k', &arg(args, 0))?;
            for index in [1, 2] {
                let bound = vm.to_zstr(&arg(args, index))?;
                if !matches!(bound.as_bytes(), b"-" | b"+")
                    && !bound.as_bytes().starts_with(b"[")
                    && !bound.as_bytes().starts_with(b"(")
                {
                    vm.warn(format!(
                        "{}(): Min/Max args can be '-' or '+', or start with '[' or '('",
                        vm.current_function_name()
                    ));
                    return None;
                }
                command.arg(bound.as_bytes());
            }
            if provided == 5 {
                command
                    .arg("LIMIT")
                    .arg(to_long(&arg(args, 3)))
                    .arg(to_long(&arg(args, 4)));
            }
            Reply::DataList
        }
        "ZDIFF" | "ZDIFFSTORE" | "ZINTER" | "ZINTERSTORE" | "ZUNION" | "ZUNIONSTORE" => {
            let store = method.ends_with("STORE");
            if store {
                add(vm, options, &mut command, b'k', &arg(args, 0))?;
            }
            let first = usize::from(store);
            let keys = array_values(&arg(args, first))?;
            if keys.is_empty() {
                return None;
            }
            command.arg(keys.len());
            for key in keys {
                add(vm, options, &mut command, b'k', &key)?;
            }
            let diff = method.starts_with("ZDIFF");
            if !diff
                && let Some(weights) = array_values(&arg(args, first + 1))
                && !weights.is_empty()
            {
                command.arg("WEIGHTS");
                for weight in weights {
                    add(vm, options, &mut command, b's', &weight)?;
                }
            }
            let parameters = arg(args, first + 1 + usize::from(!diff));
            if store {
                if !parameters.is_null() {
                    command.arg("AGGREGATE");
                    add(vm, options, &mut command, b's', &parameters)?;
                }
                Reply::Count
            } else {
                match zrange_options(vm, &mut command, &parameters) {
                    Reply::Scores => Reply::Scores,
                    _ => Reply::Strings,
                }
            }
        }
        _ => unreachable!(),
    };
    Some((command, reply))
}

pub(super) fn script_arguments(vm: &mut Vm, args: &CallArgs, command: &mut Cmd) -> Option<()> {
    let Zval::Str(operation) = arg(args, 0) else {
        return None;
    };
    match (operation.to_ascii_uppercase().as_slice(), args.len()) {
        (b"KILL", 1) | (b"FLUSH", 1) => {
            command.arg(operation.as_bytes());
        }
        (b"FLUSH", 2) => {
            let Zval::Str(mode) = arg(args, 1) else {
                return None;
            };
            if !mode.eq_ignore_ascii_case(b"ASYNC") && !mode.eq_ignore_ascii_case(b"SYNC") {
                return None;
            }
            command.arg("FLUSH").arg(mode.as_bytes());
        }
        (b"LOAD", 2) => {
            let Zval::Str(script) = arg(args, 1) else {
                return None;
            };
            if script.is_empty() {
                return None;
            }
            command.arg("LOAD").arg(script.as_bytes());
        }
        (b"EXISTS", 2..) => {
            command.arg("EXISTS");
            for value in args.slice(1..).iter() {
                command.arg(vm.to_zstr(&value.deref())?.as_bytes());
            }
        }
        _ => return None,
    }
    Some(())
}

fn restore_options(vm: &mut Vm, command: &mut Cmd, options: Zval) {
    let Some(options) = options.as_arr() else {
        return;
    };
    let options = options.map_entries_owned(|key, value| (key.clone(), value.deref()));
    let mut age = None;
    let mut replace = false;
    let mut absolute_ttl = false;
    for (key, value) in options {
        let warning = match key {
            Key::Str(key) => {
                let value = to_long(&value);
                if key.eq_ignore_ascii_case(b"IDLETIME") {
                    if value >= 0 {
                        age = Some(("IDLETIME", value));
                        continue;
                    }
                    "IDLETIME must be >= 0".to_owned()
                } else if key.eq_ignore_ascii_case(b"FREQ") {
                    if (0..=255).contains(&value) {
                        age = Some(("FREQ", value));
                        continue;
                    }
                    "FREQ must be >= 0 and <= 255".to_owned()
                } else {
                    format!("Unknown RESTORE option '{}'", key.to_string_lossy())
                }
            }
            Key::Int(_) => {
                let Zval::Str(value) = value else { continue };
                if value.eq_ignore_ascii_case(b"REPLACE") {
                    replace = true;
                    continue;
                }
                if value.eq_ignore_ascii_case(b"ABSTTL") {
                    absolute_ttl = true;
                    continue;
                }
                format!("Unknown RESTORE option '{}'", value.to_string_lossy())
            }
        };
        vm.warn(format!("{}(): {warning}", vm.current_function_name()));
    }
    if replace {
        command.arg("REPLACE");
    }
    if absolute_ttl {
        command.arg("ABSTTL");
    }
    if let Some((age, value)) = age {
        command.arg(age).arg(value);
    }
}

fn zrange_options(vm: &Vm, command: &mut Cmd, options: &Zval) -> Reply {
    let mut with_scores = matches!(options, Zval::Bool(true));
    if let Some(options) = options.as_arr() {
        for (key, value) in options.iter() {
            let value = value.deref();
            let keyword = match &*key {
                Key::Str(key) => key.to_ascii_uppercase(),
                Key::Int(_) => vm.zval_to_bytes_silent(&value).to_ascii_uppercase(),
            };
            match keyword.as_slice() {
                b"WITHSCORES" => with_scores = truthy(&value),
                b"BYSCORE" | b"BYLEX" | b"REV" if truthy(&value) => {
                    command.arg(keyword);
                }
                b"LIMIT" => {
                    if let Some(limit) = array_values(&value)
                        && let [offset, count] = limit.as_slice()
                    {
                        command
                            .arg("LIMIT")
                            .arg(to_long(offset))
                            .arg(to_long(count));
                    }
                }
                b"AGGREGATE" if matches!(value, Zval::Str(_)) => {
                    command
                        .arg("AGGREGATE")
                        .arg(vm.zval_to_bytes_silent(&value));
                }
                _ => {}
            }
        }
    }
    if with_scores {
        command.arg("WITHSCORES");
        Reply::Scores
    } else {
        Reply::DataList
    }
}

pub(super) fn scan(vm: &mut Vm, args: &mut CallArgs, method: &str) -> Zval {
    let object = client(vm);
    let (options, clustered, transaction) = with_client(&object, |client| {
        (
            client.options.clone(),
            client.cluster.is_some(),
            client
                .cluster
                .as_ref()
                .is_some_and(|cluster| cluster::mode(cluster) == MULTI),
        )
    });
    let offset = usize::from(method != "SCAN");
    let directed = clustered && offset == 0;
    if transaction {
        let message = if directed {
            "SCAN type commands can't be called in MULTI mode"
        } else {
            "SCAN type commands can't be called in MULTI mode!"
        };
        vm.throw_error("RedisClusterException", message);
        return FALSE;
    }
    let pattern_index = offset + 1 + usize::from(directed);
    let input = arg(args, offset);
    let mut cursor = vm.zval_to_bytes_silent(&input);
    if !input.is_null() && cursor == b"0" {
        return FALSE;
    }
    if cursor.is_empty() {
        cursor.push(b'0');
    }
    if !clustered && !ensure_connection(vm, &object) {
        return FALSE;
    }
    loop {
        let mut command = redis::cmd(method);
        if offset != 0 {
            command.arg(options.key(&vm.zval_to_bytes_silent(&arg(args, 0))));
        }
        command.arg(&cursor);
        if let Zval::Str(pattern) = arg(args, pattern_index) {
            command.arg("MATCH");
            if options.scan_prefix {
                command.arg(options.key(&pattern));
            } else {
                command.arg(pattern.as_bytes());
            }
        }
        let count = to_long(&arg(args, pattern_index + 1));
        if count > 0 {
            command.arg("COUNT").arg(count);
        }
        if offset == 0
            && !clustered
            && let Zval::Str(kind) = arg(args, 3)
        {
            command.arg("TYPE").arg(kind.as_bytes());
        }
        let response = if clustered {
            let target = directed.then(|| arg(args, 1));
            cluster::scan_request(vm, &object, &command, target.as_ref(), &options)
        } else {
            with_client(&object, |client| {
                if client.mode != ATOMIC {
                    return Ok(None);
                }
                client
                    .connection
                    .as_mut()
                    .unwrap()
                    .request(&command)
                    .map(Some)
            })
        };
        let reply = match response {
            Ok(Some(Value::Array(reply))) => reply,
            Ok(Some(Value::ServerError(error))) => {
                with_client(&object, |client| {
                    client.last_error = Some(server_error(&error))
                });
                if clustered {
                    vm.throw_error(
                        "RedisClusterException",
                        if directed {
                            "Couldn't process SCAN response from node"
                        } else {
                            "Couldn't read SCAN response"
                        },
                    );
                }
                return FALSE;
            }
            Ok(_) => return FALSE,
            Err(_) if clustered => {
                if vm.exception.is_none() {
                    vm.throw_error(
                        "RedisClusterException",
                        if directed {
                            "Couldn't send SCAN to node"
                        } else {
                            "Couldn't send SCAN command"
                        },
                    );
                }
                return FALSE;
            }
            Err(_) => return connection_failed(vm, &object),
        };
        let mut reply = reply.into_iter();
        let Some(Value::BulkString(next)) = reply.next() else {
            return FALSE;
        };
        cursor = next;
        if let Zval::Ref(reference) = &*args.at(offset) {
            let index = std::str::from_utf8(&cursor)
                .ok()
                .and_then(|value| value.parse::<i64>().ok());
            reference.set(index.map_or_else(|| Zval::Str(ZStr::from_slice(&cursor)), Zval::Long));
        }
        let Some(Value::Array(values)) = reply.next() else {
            return FALSE;
        };
        if values.is_empty() && cursor != b"0" && options.scan_retry {
            continue;
        }
        let kind = match method {
            "HSCAN" => Reply::Hash,
            "ZSCAN" => Reply::Scores,
            "SSCAN" => Reply::DataList,
            _ => Reply::Strings,
        };
        return kind.decode(vm, &options, Value::Array(values));
    }
}
