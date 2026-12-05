use super::commands::Reply;
use super::*;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Query {
    Radius,
    Search,
    Store,
}

#[derive(Default)]
struct SearchOptions {
    coordinates: bool,
    distance: bool,
    hash: bool,
    order: Option<&'static str>,
    count: Option<i64>,
    any: bool,
    store_distance: bool,
    destination: Option<(&'static str, Vec<u8>)>,
}

impl SearchOptions {
    fn parse(vm: &mut Vm, options: &Options, args: Zval, query: Query) -> Option<Self> {
        let mut result = Self::default();
        let Some(args) = args.as_arr() else {
            return Some(result);
        };
        let args = args.map_entries_owned(|key, value| (key.clone(), value.deref()));
        for (key, value) in args {
            if let Key::Str(key) = &key {
                if key.eq_ignore_ascii_case(b"COUNT") {
                    if !result.set_count(&value, query) {
                        warn(
                            vm,
                            if query == Query::Store {
                                "COUNT must be an integer > 0!"
                            } else {
                                "Invalid COUNT value"
                            },
                        );
                        return None;
                    }
                    continue;
                }
                if query == Query::Radius && result.destination.is_none() {
                    let mode = if key.eq_ignore_ascii_case(b"STORE") {
                        Some("STORE")
                    } else if key.eq_ignore_ascii_case(b"STOREDIST") {
                        Some("STOREDIST")
                    } else {
                        None
                    };
                    if let Some(mode) = mode {
                        result.destination = Some((mode, options.key(&vm.to_zstr(&value)?)));
                    }
                }
                if query != Query::Search {
                    continue;
                }
            }
            if let Zval::Str(value) = value {
                match value.to_ascii_uppercase().as_slice() {
                    b"ASC" => result.order = Some("ASC"),
                    b"DESC" => result.order = Some("DESC"),
                    b"WITHCOORD" if query != Query::Store => result.coordinates = true,
                    b"WITHDIST" if query != Query::Store => result.distance = true,
                    b"WITHHASH" if query != Query::Store => result.hash = true,
                    b"STOREDIST" if query == Query::Store => result.store_distance = true,
                    _ => {}
                }
            }
        }
        if result.destination.is_some() && result.details() {
            warn(
                vm,
                "STORE[DIST] is not compatible with WITHCOORD, WITHDIST or WITHHASH",
            );
            return None;
        }
        Some(result)
    }

    fn set_count(&mut self, value: &Zval, query: Query) -> bool {
        match value {
            Zval::Long(count) if *count > 0 => self.count = Some(*count),
            Zval::Arr(array) if query != Query::Store => {
                if let Some(count) = array.query_int(0, Zval::deref) {
                    let Zval::Long(count) = count else {
                        return false;
                    };
                    if count <= 0 {
                        return false;
                    }
                    self.count = Some(count);
                }
                if let Some(any) = array.query_int(1, Zval::deref) {
                    self.any = truthy(&any);
                }
            }
            _ => return false,
        }
        true
    }

    fn details(&self) -> bool {
        self.coordinates || self.distance || self.hash
    }

    fn append(self, command: &mut Cmd) {
        for (present, option) in [
            (self.coordinates, "WITHCOORD"),
            (self.distance, "WITHDIST"),
            (self.hash, "WITHHASH"),
        ] {
            if present {
                command.arg(option);
            }
        }
        if let Some(order) = self.order {
            command.arg(order);
        }
        if let Some(count) = self.count {
            command.arg("COUNT").arg(count);
            if self.any {
                command.arg("ANY");
            }
        }
        if let Some((mode, destination)) = self.destination {
            command.arg(mode).arg(destination);
        } else if self.store_distance {
            command.arg("STOREDIST");
        }
    }
}

fn warn(vm: &mut Vm, reason: &str) {
    vm.warn(format!("{}(): {reason}", vm.current_function_name()));
}

pub(super) fn call(vm: &mut Vm, args: &mut CallArgs, name: &str) -> Zval {
    let object = client(vm);
    let (options, clustered) = with_client(&object, |client| {
        (client.options.clone(), client.cluster.is_some())
    });
    let Some((command, reply)) = build(vm, args, &options, clustered, name) else {
        return FALSE;
    };
    request(vm, &object, command, reply)
}

fn build(
    vm: &mut Vm,
    args: &CallArgs,
    options: &Options,
    clustered: bool,
    name: &str,
) -> Option<(Cmd, Reply)> {
    let mut command = redis::cmd(name);
    let key = options.key(&vm.to_zstr(&arg(args, 0))?);
    command.arg(&key);
    let shape = match name {
        "GEOADD" => {
            let mut arguments = args
                .slice(1..)
                .iter()
                .map(|value| value.deref())
                .collect::<Vec<_>>();
            if arguments.len() % 3 == 2 {
                let method = vm.current_function_name();
                vm.throw_error(
                    "ArgumentCountError",
                    format!(
                        "{method}() expects at least 4 arguments, {} given",
                        args.len()
                    ),
                );
                return None;
            }
            if arguments.len() % 3 == 1 {
                let option = arguments.pop()?;
                let Some(option) = option.as_arr() else {
                    warn(vm, "Invalid options value");
                    return None;
                };
                let mut conditional = None;
                let mut changed = false;
                for (_, value) in option.iter() {
                    if let Zval::Str(value) = value.deref() {
                        match value.to_ascii_uppercase().as_slice() {
                            b"NX" => conditional = Some("NX"),
                            b"XX" => conditional = Some("XX"),
                            b"CH" => changed = true,
                            _ => {}
                        }
                    }
                }
                if let Some(conditional) = conditional {
                    command.arg(conditional);
                }
                if changed {
                    command.arg("CH");
                }
            }
            let (locations, _) = arguments.as_chunks::<3>();
            for [longitude, latitude, member] in locations {
                command.arg(to_double(longitude)).arg(to_double(latitude));
                command.arg(options.pack(vm, member)?);
            }
            Reply::Count
        }
        "GEOSEARCH" | "GEOSEARCHSTORE" => {
            let store = name == "GEOSEARCHSTORE";
            let offset = usize::from(store);
            if store {
                let source = options.key(&vm.to_zstr(&arg(args, 1))?);
                if clustered && cluster::slot(&key) != cluster::slot(&source) {
                    warn(vm, "All keys must hash to the same slot");
                    return None;
                }
                command.arg(source);
            }
            let position = arg(args, 1 + offset);
            let shape = arg(args, 2 + offset);
            let unit = arg(args, 3 + offset);
            append_shape(vm, &mut command, position, shape, unit)?;
            let query = if store { Query::Store } else { Query::Search };
            let options = SearchOptions::parse(vm, options, arg(args, 4 + offset), query)?;
            let reply = if store {
                Reply::Count
            } else if options.details() {
                Reply::GeoSearch
            } else {
                Reply::Strings
            };
            options.append(&mut command);
            reply
        }
        _ => {
            let by_member = matches!(name, "GEORADIUSBYMEMBER" | "GEORADIUSBYMEMBER_RO");
            let radius_arg = if by_member { 2 } else { 3 };
            if by_member {
                command.arg(vm.to_zstr(&arg(args, 1))?.as_bytes());
            } else {
                command
                    .arg(to_double(&arg(args, 1)))
                    .arg(to_double(&arg(args, 2)));
            }
            command.arg(to_double(&arg(args, radius_arg)));
            command.arg(vm.to_zstr(&arg(args, radius_arg + 1))?.as_bytes());
            let options =
                SearchOptions::parse(vm, options, arg(args, radius_arg + 2), Query::Radius)?;
            if clustered
                && options
                    .destination
                    .as_ref()
                    .is_some_and(|(_, destination)| {
                        cluster::slot(&key) != cluster::slot(destination)
                    })
            {
                warn(vm, "Key and STORE[DIST] key must hash to the same slot");
                return None;
            }
            options.append(&mut command);
            Reply::Raw
        }
    };
    Some((command, shape))
}

fn append_shape(
    vm: &mut Vm,
    command: &mut Cmd,
    position: Zval,
    shape: Zval,
    unit: Zval,
) -> Option<()> {
    let dimensions = match &shape {
        Zval::Long(_) | Zval::Double(_) => 0,
        Zval::Arr(array)
            if array.len() == 2 || (array.len() >= 6 && array.len().is_multiple_of(2)) =>
        {
            array.len()
        }
        _ => {
            warn(vm, "Invalid shape dimensions");
            return None;
        }
    };
    let polygon = dimensions >= 6;
    if !polygon {
        match position {
            Zval::Str(member) if !member.is_empty() => {
                command.arg("FROMMEMBER").arg(member.as_bytes());
            }
            Zval::Arr(position) if position.len() == 2 => {
                command.arg("FROMLONLAT");
                for (_, coordinate) in position.iter() {
                    command.arg(to_double(&coordinate.deref()));
                }
            }
            _ => {
                warn(vm, "Invalid position");
                return None;
            }
        }
    }
    if let Zval::Arr(dimensions) = shape {
        if polygon {
            command.arg("BYPOLYGON").arg(dimensions.len() / 2);
        } else {
            command.arg("BYBOX");
        }
        for (_, coordinate) in dimensions.iter() {
            command.arg(to_double(&coordinate.deref()));
        }
    } else {
        command.arg("BYRADIUS").arg(to_double(&shape));
    }
    if !polygon {
        command.arg(vm.to_zstr(&unit)?.as_bytes());
    }
    Some(())
}

pub(super) fn search_result(vm: &mut Vm, options: &Options, rows: Vec<Value>) -> Option<Zval> {
    let mut result = ZArray::new();
    for row in rows {
        let Value::Array(values) = row else {
            return None;
        };
        let mut values = values.into_iter();
        let Value::BulkString(member) = values.next()? else {
            return None;
        };
        let values = values
            .map(|value| match value {
                Value::Array(coordinates) => {
                    Reply::Floats.decode(vm, options, Value::Array(coordinates))
                }
                Value::BulkString(_) => Reply::Float.decode(vm, options, value),
                value => Reply::Raw.decode(vm, options, value),
            })
            .collect();
        result.set(Key::from_bytes(&member), list(values));
    }
    Some(result.into())
}
