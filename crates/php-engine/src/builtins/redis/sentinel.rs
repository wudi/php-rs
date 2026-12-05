use crate::extension::{ClassDefinition, NativeClassHandlers};

use super::commands::Reply;
use super::*;

fn sentinel_create(_vm: &mut Vm, _class: &Rc<ClassEntry>) -> Extra {
    let mut client = Box::<Client>::default();
    client.settings = Settings::new(b"127.0.0.1".to_vec(), 26379);
    client.settings.sentinel = true;
    Extra::Native(client)
}

fn sentinel_construct(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    configure(vm, args, 26379, true)
}

enum Response {
    Single(Reply),
    MasterAddress,
    Entries,
}

fn sentinel_command(vm: &mut Vm, args: &mut CallArgs, name: &str, response: Response) -> Zval {
    let object = client(vm);
    let mut command = if name == "PING" {
        redis::cmd(name)
    } else {
        let mut command = redis::cmd("SENTINEL");
        command.arg(name);
        command
    };
    if has_arg(args, 0) {
        command.arg(vm.zval_to_bytes_silent(&arg(args, 0)));
    }
    let master_address = matches!(&response, Response::MasterAddress);
    match response {
        Response::Single(reply) => request(vm, &object, command, reply),
        Response::MasterAddress | Response::Entries => {
            if !ensure_connection(vm, &object) {
                return FALSE;
            }
            let response = with_client(&object, |client| {
                client.connection.as_mut().unwrap().request(&command)
            });
            match response {
                Ok(Value::Nil) if master_address => list(Vec::new()),
                Ok(value) if master_address => decode_reply(vm, &object, Reply::Strings, value),
                Ok(Value::Array(entries)) => list(
                    entries
                        .into_iter()
                        .map(|entry| decode_reply(vm, &object, Reply::Pairs, entry))
                        .collect(),
                ),
                Ok(response) => decode_reply(vm, &object, Reply::Raw, response),
                Err(_) => connection_failed(vm, &object),
            }
        }
    }
}

macro_rules! sentinel_methods {
    ($($name:literal = $signature:literal => $handler:expr;)*) => {
        static HANDLERS: NativeClassHandlers = NativeClassHandlers {
            create: Some(sentinel_create),
            ..NativeClassHandlers::new("redissentinel", &[$(($name, $handler)),*])
        };

        pub(super) const CLASS: ClassDefinition = ClassDefinition {
            name: "RedisSentinel",
            declaration: concat!("class RedisSentinel {", $($signature, " {}",)* "}"),
            handlers: &HANDLERS,
            clone: None,
        };
    };
}

sentinel_methods! {
    "__construct" = "public function __construct(?array $options = null)" => sentinel_construct;
    "ckquorum" = "public function ckquorum(string $master)" => |vm, args| sentinel_command(vm, args, "CKQUORUM", Response::Single(Reply::Status));
    "failover" = "public function failover(string $master)" => |vm, args| sentinel_command(vm, args, "FAILOVER", Response::Single(Reply::Status));
    "flushconfig" = "public function flushconfig()" => |vm, args| sentinel_command(vm, args, "FLUSHCONFIG", Response::Single(Reply::Status));
    "getmasteraddrbyname" = "public function getMasterAddrByName(string $master)" => |vm, args| sentinel_command(vm, args, "GET-MASTER-ADDR-BY-NAME", Response::MasterAddress);
    "master" = "public function master(string $master)" => |vm, args| sentinel_command(vm, args, "MASTER", Response::Single(Reply::Pairs));
    "masters" = "public function masters()" => |vm, args| sentinel_command(vm, args, "MASTERS", Response::Entries);
    "myid" = "public function myid(): string" => |vm, args| sentinel_command(vm, args, "MYID", Response::Single(Reply::Data));
    "ping" = "public function ping()" => |vm, args| sentinel_command(vm, args, "PING", Response::Single(Reply::Status));
    "reset" = "public function reset(string $pattern)" => |vm, args| sentinel_command(vm, args, "RESET", Response::Single(Reply::Count));
    "sentinels" = "public function sentinels(string $master)" => |vm, args| sentinel_command(vm, args, "SENTINELS", Response::Entries);
    "slaves" = "public function slaves(string $master)" => |vm, args| sentinel_command(vm, args, "SLAVES", Response::Entries);
}
