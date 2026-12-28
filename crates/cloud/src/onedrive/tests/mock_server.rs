//! An HTTP server on a local port that gives prepared answers and keeps the requests.

use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use serde_json::{Value, json};

/// What the server says to one request. `{server}` stands for its URL.
pub(super) struct Answer {
    status: u16,
    headers: String,
    body: String,
}

impl Answer {
    pub(super) fn new(status: u16, body: &str) -> Self {
        Self {
            status,
            headers: String::new(),
            body: body.to_owned(),
        }
    }

    pub(super) fn json(status: u16, body: Value) -> Self {
        Self::new(status, &body.to_string())
    }

    /// An error as Graph describes it.
    pub(super) fn error(status: u16, code: &str) -> Self {
        Self::json(
            status,
            json!({ "error": { "code": code, "message": "as asked" } }),
        )
    }

    pub(super) fn header(mut self, name: &str, value: &str) -> Self {
        self.headers += &format!("{name}: {value}\r\n");
        self
    }
}

#[derive(Debug, Clone)]
pub(super) struct Received {
    /// The method and the path.
    pub line: String,
    /// With names in lower case.
    headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl Received {
    pub(super) fn header(&self, name: &str) -> Option<&str> {
        let mut headers = self.headers.iter();
        headers.find(|(n, _)| n == name).map(|(_, v)| v.as_str())
    }
}

pub(super) struct MockServer {
    pub url: String,
    requests: Arc<Mutex<Vec<Received>>>,
}

impl MockServer {
    /// Serve `answers`, one for each request in turn. After the last one, connections fail.
    pub(super) fn start(answers: Vec<Answer>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let requests = Arc::new(Mutex::new(Vec::new()));
        let (kept, server) = (Arc::clone(&requests), url.clone());
        thread::spawn(move || {
            for answer in answers {
                let (stream, _) = listener.accept().unwrap();
                let mut reader = BufReader::new(stream);
                let request = receive(&mut reader);
                kept.lock().unwrap().push(request);
                send(reader.into_inner(), &answer, &server);
            }
        });
        Self { url, requests }
    }

    /// Answer every request with what `respond` says to its line, after `delay`, as many at once
    /// as come.
    pub(super) fn routed(
        delay: Duration,
        respond: impl Fn(&str) -> Answer + Send + Sync + 'static,
    ) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let requests = Arc::new(Mutex::new(Vec::new()));
        let (kept, server, respond) = (Arc::clone(&requests), url.clone(), Arc::new(respond));
        thread::spawn(move || {
            for stream in listener.incoming() {
                let (kept, server, respond) = (kept.clone(), server.clone(), respond.clone());
                thread::spawn(move || {
                    let mut reader = BufReader::new(stream.unwrap());
                    let request = receive(&mut reader);
                    let answer = respond(&request.line);
                    kept.lock().unwrap().push(request);
                    thread::sleep(delay);
                    send(reader.into_inner(), &answer, &server);
                });
            }
        });
        Self { url, requests }
    }

    pub(super) fn requests(&self) -> Vec<Received> {
        self.requests.lock().unwrap().clone()
    }

    pub(super) fn request_lines(&self) -> Vec<String> {
        self.requests().into_iter().map(|r| r.line).collect()
    }
}

fn receive(reader: &mut BufReader<TcpStream>) -> Received {
    let first = read_line(reader);
    let line = first.trim_end_matches(" HTTP/1.1").to_owned();
    let mut request = Received {
        line,
        headers: Vec::new(),
        body: Vec::new(),
    };
    loop {
        let line = read_line(reader);
        let Some((name, value)) = line.split_once(": ") else {
            break;
        };
        (request.headers).push((name.to_ascii_lowercase(), value.to_owned()));
    }
    let length = request.header("content-length").unwrap_or("0");
    request.body = vec![0; length.parse().unwrap()];
    reader.read_exact(&mut request.body).unwrap();
    request
}

fn read_line(reader: &mut BufReader<TcpStream>) -> String {
    let mut line = String::new();
    reader.read_line(&mut line).unwrap();
    line.trim_end().to_owned()
}

fn send(mut stream: TcpStream, answer: &Answer, server: &str) {
    let body = answer.body.replace("{server}", server);
    let headers = answer.headers.replace("{server}", server);
    let status = answer.status;
    let head = format!("HTTP/1.1 {status} Mock\r\n{headers}Connection: close\r\n");
    let head = if status == 204 {
        format!("{head}\r\n")
    } else {
        format!("{head}Content-Length: {}\r\n\r\n", body.len())
    };
    stream.write_all((head + &body).as_bytes()).unwrap();
}
