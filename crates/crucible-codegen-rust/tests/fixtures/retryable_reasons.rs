use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use retry_reasons_sdk::{Config, Error, Retry, WriteError, WriteInput, WritesClient};

#[tokio::main(flavor = "current_thread")]
async fn main() {
    for (reason, token) in [
        ("concurrentModification", None),
        ("writeOutcomeUnknown", Some("explicit")),
    ] {
        check(reason, token, 2, 2, "0.035", false, false).await;
    }
    check("concurrentModification", None, 2, 2, "0.035", false, true).await;
    for (reason, attempts) in [
        ("organizationSuspended", 1),
        ("versionMismatch", 1),
        ("invalidState", 1),
        ("futureReason", 1),
        ("writeOutcomeUnknown", 3),
    ] {
        check(reason, None, attempts, 0, "0", false, false).await;
    }
    check("writeOutcomeUnknown", None, 1, 0, "120", true, false).await;
}

async fn check(
    reason: &'static str,
    token: Option<&str>,
    attempts: usize,
    succeed_on: usize,
    retry_after: &'static str,
    deadline: bool,
    malformed: bool,
) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let (stop, done) = mpsc::channel();
    let server = std::thread::spawn(move || {
        let mut requests = Vec::new();
        loop {
            let (mut stream, _) = match listener.accept() {
                Ok(connection) => connection,
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    if done.try_recv().is_ok() {
                        return requests;
                    }
                    std::thread::sleep(Duration::from_millis(1));
                    continue;
                }
                Err(error) => panic!("accept request: {error}"),
            };
            stream.set_nonblocking(false).unwrap();
            stream.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
            let mut reader = BufReader::new(&mut stream);
            let mut length = None;
            loop {
                let mut line = String::new();
                assert_ne!(reader.read_line(&mut line).unwrap(), 0);
                if line == "\r\n" {
                    break;
                }
                if let Some((name, value)) = line.split_once(':')
                    && name.eq_ignore_ascii_case("content-length")
                {
                    length = Some(value.trim().parse().unwrap());
                }
            }
            let mut body = vec![0; length.unwrap()];
            reader.read_exact(&mut body).unwrap();
            let succeeded = requests.len() + 1 == succeed_on;
            requests.push((body, Instant::now()));
            let (status, response) = if succeeded {
                ("200 OK", r#"{"value":"saved"}"#.to_owned())
            } else if malformed {
                ("409 Conflict", format!(r#"{{"reason":"{reason}","attempt":"bad"}}"#))
            } else {
                ("409 Conflict", format!(r#"{{"reason":"{reason}"}}"#))
            };
            write!(
                stream,
                "HTTP/1.1 {status}\r\nContent-Length: {}\r\nContent-Type: application/json\r\nRetry-After: {retry_after}\r\nConnection: close\r\n\r\n{response}",
                response.len()
            )
            .unwrap();
        }
    });
    let client = WritesClient::new(
        Config::new(endpoint)
            .retry(Retry {
                max_attempts: 3,
                base_delay: Duration::from_millis(30),
                max_delay: Duration::from_millis(30),
            })
            .timeout(if deadline {
                Duration::from_millis(350)
            } else {
                Duration::from_secs(2)
            }),
    );
    let mut input = WriteInput::builder().value("write");
    if let Some(token) = token {
        input = input.client_token(token);
    }
    let result = client.write(input.build().unwrap()).await;
    stop.send(()).unwrap();
    let requests = server.join().unwrap();
    assert_eq!(requests.len(), attempts, "{reason}");
    let first = &requests[0].0;
    assert!(requests.iter().all(|(body, _)| body == first));
    let body: serde_json::Value = serde_json::from_slice(first).unwrap();
    let received = body["clientToken"].as_str().unwrap();
    assert!(!received.is_empty());
    if let Some(token) = token {
        assert_eq!(received, token);
    }
    if succeed_on != 0 {
        assert_eq!(result.unwrap().value, "saved");
        assert!(requests[1].1.duration_since(requests[0].1) >= Duration::from_millis(35));
    } else if deadline {
        assert!(matches!(result, Err(Error::Timeout)), "{result:?}");
    } else {
        let Err(Error::Service(error)) = result else {
            panic!("expected modeled conflict: {result:?}");
        };
        let WriteError::Conflict(conflict) = error.error else {
            panic!("expected conflict");
        };
        assert_eq!(conflict.reason.value().unwrap().as_str(), reason);
    }
}
