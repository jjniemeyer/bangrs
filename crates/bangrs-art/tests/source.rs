//! `ArchiveSource` against a server on this machine.

use bangrs_art::{ArchiveSource, CoverSource, MAX_BODY};
use bangrs_core::ReleaseId;
use std::io::{self, BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

const ID: ReleaseId = ReleaseId(0x00a1_b2c3_d4e5_4f60_8a9b_0c1d_2e3f_4a5b);

/// Answers one connection per reply, in order. `replies` gets the
/// server's own address, for redirects. Returns that address and each
/// request's head as it arrives.
fn server(replies: impl Fn(&str) -> Vec<Vec<u8>>) -> (String, mpsc::Receiver<String>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let replies = replies(&base);
    let (tx, heads) = mpsc::channel();
    // `replies` comes first in the `zip`, so the thread ends after the
    // last reply instead of waiting for another connection.
    thread::spawn(move || {
        let answer = |(reply, stream): (Vec<u8>, io::Result<TcpStream>)| {
            let stream = stream.unwrap();
            let head: Vec<String> = BufReader::new(&stream)
                .lines()
                .map_while(Result::ok)
                .take_while(|l| !l.is_empty())
                .collect();
            let _ = tx.send(head.join("\n"));
            // The client hangs up on a picture that is too large.
            let _ = (&stream).write_all(&reply);
        };
        replies
            .into_iter()
            .zip(listener.incoming())
            .for_each(answer);
    });
    (base, heads)
}

/// `headers` is empty or ends in a line break.
fn reply(status: &str, headers: &str, body: &[u8]) -> Vec<u8> {
    let head = format!(
        "HTTP/1.1 {status}\r\nContent-Length: {}\r\n\
         Connection: close\r\n{headers}\r\n",
        body.len()
    );
    [head.as_bytes(), body].concat()
}

/// The next request's head, or nothing if none was made.
fn next_head(heads: &mpsc::Receiver<String>) -> String {
    heads
        .recv_timeout(Duration::from_secs(2))
        .unwrap_or_default()
}

#[test]
fn follows_a_redirect_to_the_picture() {
    let (base, heads) = server(|base| {
        let to = format!("Location: {base}/picture\r\n");
        vec![
            reply("307 Temporary Redirect", &to, b""),
            reply("200 OK", "", b"pixels"),
        ]
    });
    let got = ArchiveSource::at(&base, false).front(ID);
    assert_eq!(got.ok().flatten(), Some(b"pixels".to_vec()));
    let first = next_head(&heads);
    let want = "GET /release/00a1b2c3-d4e5-4f60-8a9b-0c1d2e3f4a5b/front-250 ";
    assert!(first.starts_with(want), "{first}");
}

#[test]
fn not_found_means_no_cover() {
    let (base, _heads) = server(|_| vec![reply("404 Not Found", "", b"")]);
    let got = ArchiveSource::at(&base, false).front(ID);
    assert_eq!(got.ok(), Some(None));
}

#[test]
fn unavailable_is_an_error() {
    let (base, _heads) = server(|_| vec![reply("503 Service Unavailable", "", b"")]);
    assert!(ArchiveSource::at(&base, false).front(ID).is_err());
}

#[test]
fn a_huge_picture_is_an_error() {
    let body = vec![0; MAX_BODY as usize + 1];
    let (base, _heads) = server(|_| vec![reply("200 OK", "", &body)]);
    assert!(ArchiveSource::at(&base, false).front(ID).is_err());
}

#[test]
fn names_itself() {
    let (base, heads) = server(|_| vec![reply("404 Not Found", "", b"")]);
    let _ = ArchiveSource::at(&base, false).front(ID);
    let head = next_head(&heads).to_ascii_lowercase();
    let agents: Vec<&str> = head
        .lines()
        .filter(|l| l.starts_with("user-agent:"))
        .collect();
    let want = format!("user-agent: bangrs-{}", env!("CARGO_PKG_VERSION"));
    assert_eq!(agents, [want]);
}

#[test]
fn refuses_plain_http() {
    let (base, heads) = server(|_| vec![reply("200 OK", "", b"pixels")]);
    assert!(ArchiveSource::at(&base, true).front(ID).is_err());
    let seen = heads.recv_timeout(Duration::from_millis(50));
    assert!(seen.is_err(), "a request was made: {seen:?}");
}
