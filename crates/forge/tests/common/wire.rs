//! HTTP as each test's forge speaks it: a server on this machine that hands on what it is asked, and
//! sends back what it is told to.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};

use serde_json::Value;

/// What came over the wire.
#[derive(Clone, Debug)]
pub struct Request {
    pub method: String,
    /// From the first slash on, with its query, and still encoded.
    pub url: String,
    /// The value of `Authorization`.
    pub authorization: Option<String>,
    /// All of its headers, in lowercase.
    #[allow(dead_code, reason = "not every forge's tests look at them")]
    pub headers: Vec<String>,
    /// Null without a body.
    pub body: Value,
}

#[derive(Clone, Debug)]
pub struct Answer {
    pub status: u16,
    pub headers: Vec<(&'static str, String)>,
    pub body: String,
}

/// Answers each request with what `answer` makes of it, and returns where. Its thread ends with the
/// test binary.
pub fn serve(answer: impl Fn(Request) -> Answer + Clone + Send + 'static) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").expect("listen on a free port");
    let origin = format!("http://{}", listener.local_addr().expect("have a port"));
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let answer = answer.clone();
            std::thread::spawn(move || {
                // Whoever connected may have asked nothing, or be gone before the answer.
                if let Some(request) = read(&stream) {
                    let _ = write(stream, &answer(request));
                }
            });
        }
    });
    origin
}

fn read(stream: &TcpStream) -> Option<Request> {
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    reader.read_line(&mut line).ok()?;
    let mut words = line.split_whitespace();
    let (method, url) = (words.next()?.to_owned(), words.next()?.to_owned());
    let (mut headers, mut length, mut authorization) = (Vec::new(), 0, None);
    loop {
        let mut line = String::new();
        reader.read_line(&mut line).ok()?;
        let line = line.trim();
        let Some((name, value)) = line.split_once(':') else {
            break;
        };
        match name.to_ascii_lowercase().as_str() {
            "content-length" => length = value.trim().parse().ok()?,
            "authorization" => authorization = Some(value.trim().to_owned()),
            _ => {}
        }
        headers.push(line.to_ascii_lowercase());
    }
    let mut body = vec![0; length];
    reader.read_exact(&mut body).ok()?;
    Some(Request {
        method,
        url,
        authorization,
        headers,
        body: serde_json::from_slice(&body).unwrap_or_default(),
    })
}

fn write(mut stream: TcpStream, answer: &Answer) -> std::io::Result<()> {
    let mut text = format!("HTTP/1.1 {} Answer\r\nConnection: close\r\n", answer.status);
    if answer.status != 204 {
        text += &format!("Content-Length: {}\r\n", answer.body.len());
    }
    for (name, value) in &answer.headers {
        text += &format!("{name}: {value}\r\n");
    }
    stream.write_all(format!("{text}\r\n{}", answer.body).as_bytes())
}
