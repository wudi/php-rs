use std::io::Write;
use std::net::{TcpListener, TcpStream};
use std::sync::Arc;
use std::time::{Duration, Instant};

use php_engine::builtins::extensions::ExtensionRegistry;
use php_engine::{RequestGuard, Vm};

fn execute(registry: Arc<ExtensionRegistry>, source: &str) -> String {
    let _request = RequestGuard::begin();
    let mut vm = Vm::with_extensions("cli", registry).unwrap();
    vm.capture_output();
    let status = vm.run_direct(source);
    let output = String::from_utf8(vm.take_output()).unwrap();
    assert_eq!(status, 0, "{output}");
    output
}

fn accept(listener: TcpListener) -> TcpStream {
    listener.set_nonblocking(true).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        match listener.accept() {
            Ok((stream, _)) => {
                stream.set_nonblocking(false).unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(5)))
                    .unwrap();
                stream
                    .set_write_timeout(Some(Duration::from_secs(5)))
                    .unwrap();
                return stream;
            }
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                assert!(Instant::now() < deadline, "client did not connect");
                std::thread::sleep(Duration::from_millis(5));
            }
            Err(error) => panic!("accept: {error}"),
        }
    }
}

#[test]
fn plain_tcp_and_crypto_absence_allow_error_handler_reentry() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = std::thread::spawn(move || accept(listener).write_all(b"plain").unwrap());
    let registry = Arc::new(ExtensionRegistry::select_builtins(&["standard"]).unwrap());
    let output = execute(
        registry,
        &format!(
            r#"
        $s = stream_socket_client('tcp://127.0.0.1:{port}', $errno, $error, 3);
        echo fread($s, 5), ':';
        set_error_handler(function ($level, $message) use (&$s) {{
            echo $message, ':'; fclose($s); return true;
        }});
        var_dump(stream_socket_enable_crypto($s, true, STREAM_CRYPTO_METHOD_TLS_CLIENT));
        echo (int) is_resource($s);
    "#
        ),
    );
    server.join().unwrap();
    assert_eq!(
        output,
        "plain:stream_socket_enable_crypto(): This stream does not support SSL/crypto:bool(false)\n0"
    );
}

#[test]
fn ftp_ssl_function_follows_its_independent_build_capability() {
    let registry = php_engine::builtins::extensions::shared_registry();
    let output = execute(
        registry,
        "echo (int) function_exists('ftp_ssl_connect'), ':', (int) in_array('ftp_ssl_connect', get_extension_funcs('ftp'), true);",
    );
    assert_eq!(
        output,
        if cfg!(feature = "ftp-tls") {
            "1:1"
        } else {
            "0:0"
        }
    );
}

#[cfg(any(feature = "ext-openssl", feature = "ftp-tls"))]
mod encrypted {
    use super::*;
    #[cfg(feature = "ext-openssl")]
    use std::io::Read;
    #[cfg(feature = "ftp-tls")]
    use std::io::{BufRead, BufReader};

    fn acceptor() -> openssl::ssl::SslAcceptor {
        use openssl::ssl::{SslAcceptor, SslMethod, SslVersion};
        let key = openssl::pkey::PKey::private_key_from_pem(include_bytes!(
            "../../../tests/cases/network/fixtures/key.pem"
        ))
        .unwrap();
        let cert = openssl::x509::X509::from_pem(include_bytes!(
            "../../../tests/cases/network/fixtures/cert.pem"
        ))
        .unwrap();
        let mut builder = SslAcceptor::mozilla_intermediate(SslMethod::tls_server()).unwrap();
        builder.set_certificate(&cert).unwrap();
        builder.set_private_key(&key).unwrap();
        builder
            .set_min_proto_version(Some(SslVersion::TLS1_2))
            .unwrap();
        builder
            .set_max_proto_version(Some(SslVersion::TLS1_2))
            .unwrap();
        builder.build()
    }

    #[cfg(feature = "ext-openssl")]
    #[test]
    fn public_openssl_provider_negotiates_and_captures_certificates() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let acceptor = acceptor();
        let server = std::thread::spawn(move || {
            let mut stream = acceptor.accept(accept(listener)).unwrap();
            let mut request = [0; 4];
            stream.read_exact(&mut request).unwrap();
            assert_eq!(&request, b"ping");
            stream.write_all(b"pong").unwrap();
        });
        let registry =
            Arc::new(ExtensionRegistry::select_builtins(&["standard", "openssl"]).unwrap());
        let output = execute(
            registry,
            &format!(
                r#"
            $ctx = stream_context_create(['ssl' => [
                'verify_peer' => false, 'verify_peer_name' => false,
                'capture_peer_cert' => true, 'crypto_method' => STREAM_CRYPTO_METHOD_TLSv1_2_CLIENT
            ]]);
            $s = stream_socket_client('tls://127.0.0.1:{port}', $errno, $error, 3, STREAM_CLIENT_CONNECT, $ctx);
            fwrite($s, 'ping'); echo fread($s, 4), ':';
            $meta = stream_get_meta_data($s);
            echo $meta['crypto']['protocol'], ':', get_class($meta['peer_certificate']);
            fclose($s);
        "#
            ),
        );
        server.join().unwrap();
        assert_eq!(output, "pong:TLSv1.2:OpenSSLCertificate");
    }

    #[cfg(feature = "ftp-tls")]
    #[test]
    fn ftp_ssl_logs_in_without_the_public_openssl_module() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let acceptor = acceptor();
        let server = std::thread::spawn(move || {
            let mut stream = BufReader::new(accept(listener));
            stream.get_mut().write_all(b"220 fixture\r\n").unwrap();
            let mut line = String::new();
            stream.read_line(&mut line).unwrap();
            assert_eq!(line, "AUTH TLS\r\n");
            stream.get_mut().write_all(b"234 proceed\r\n").unwrap();
            let mut stream = BufReader::new(acceptor.accept(stream.into_inner()).unwrap());
            for (expected, response) in [
                ("PBSZ 0\r\n", "200 ok\r\n"),
                ("PROT P\r\n", "200 ok\r\n"),
                ("USER user\r\n", "331 password\r\n"),
                ("PASS pass\r\n", "230 logged in\r\n"),
                ("QUIT\r\n", "221 bye\r\n"),
            ] {
                line.clear();
                stream.read_line(&mut line).unwrap();
                assert_eq!(line, expected);
                stream.get_mut().write_all(response.as_bytes()).unwrap();
            }
        });
        let registry = Arc::new(ExtensionRegistry::select_builtins(&["standard", "ftp"]).unwrap());
        assert!(registry.find(b"openssl").is_none());
        let output = execute(
            registry,
            &format!(
                r#"
            echo (int) extension_loaded('openssl'), ':';
            $ftp = ftp_ssl_connect('127.0.0.1', {port}, 3);
            echo (int) ftp_login($ftp, 'user', 'pass'); ftp_close($ftp);
        "#
            ),
        );
        server.join().unwrap();
        assert_eq!(output, "0:1");
    }
}
