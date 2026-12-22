//! HTTP/1.1 on a byte stream: reading a request and writing a response.
//!
//! The server handles the wire itself because three of its faults act on
//! the connection directly: a request never answered, a body that is not
//! JSON, and a connection closed with no response. This module is the
//! ordinary part: one request in, one response out, over anything that
//! reads and writes bytes.
//!
//! What is read: a request line and headers, then a body given by
//! `Content-Length` or by chunked transfer coding. `Expect: 100-continue`
//! is answered before the body is read. Nothing else of HTTP is
//! implemented: no pipelining guarantees beyond reading requests one after
//! another, no trailers kept, no content codings.

use std::fmt::Write as _;
use std::io::{self, BufRead, Write};

/// The most bytes a request line and its headers may take.
pub(crate) const MAX_HEAD_BYTES: usize = 64 * 1024;
/// The most bytes a request body may take, after chunked decoding.
pub(crate) const MAX_BODY_BYTES: usize = 32 * 1024 * 1024;
/// The most headers a request may carry.
const MAX_HEADERS: usize = 100;

/// One request, read whole.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Request {
    pub(crate) method: String,
    /// The target's path, without its query.
    pub(crate) path: String,
    /// The target's query, without the `?`; `None` when there is none.
    pub(crate) query: Option<String>,
    pub(crate) body: Vec<u8>,
    /// Whether the client expects the connection to stay open after the
    /// response.
    pub(crate) keep_alive: bool,
}

/// Why no request could be read.
#[derive(Debug)]
pub(crate) enum ReadError {
    /// The client closed the connection before sending anything: the
    /// ordinary end of a kept-alive connection.
    Closed,
    /// What arrived is not a request this server reads; the text says why.
    Malformed(&'static str),
    /// The head or the body is over its limit.
    TooLarge(&'static str),
    /// The connection failed. The server has nowhere to report why, so
    /// the cause is not kept.
    Io,
}

impl From<io::Error> for ReadError {
    fn from(_: io::Error) -> Self {
        Self::Io
    }
}

/// Reads one request from `reader`. `interim` is the same connection's
/// writing side, used only to answer `Expect: 100-continue`.
pub(crate) fn read_request(
    reader: &mut impl BufRead,
    interim: &mut impl Write,
) -> Result<Request, ReadError> {
    let head = read_head(reader)?;
    let mut headers = [httparse::EMPTY_HEADER; MAX_HEADERS];
    let mut parsed = httparse::Request::new(&mut headers);
    match parsed.parse(&head) {
        Ok(httparse::Status::Complete(_)) => {}
        Ok(httparse::Status::Partial) => return Err(ReadError::Malformed("incomplete head")),
        Err(httparse::Error::TooManyHeaders) => return Err(ReadError::TooLarge("headers")),
        Err(_) => return Err(ReadError::Malformed("not an HTTP request")),
    }
    let method = parsed.method.unwrap_or_default().to_owned();
    let target = parsed.path.unwrap_or_default();
    let (path, query) = match target.split_once('?') {
        Some((path, query)) => (path.to_owned(), Some(query.to_owned())),
        None => (target.to_owned(), None),
    };
    let http_1_1 = parsed.version == Some(1);
    let framing = Framing::of(parsed.headers)?;
    let keep_alive = match header(parsed.headers, "connection") {
        Some(value) if has_token(value, "close") => false,
        Some(value) if has_token(value, "keep-alive") => true,
        _ => http_1_1,
    };
    if header(parsed.headers, "expect").is_some_and(|value| has_token(value, "100-continue")) {
        interim.write_all(b"HTTP/1.1 100 Continue\r\n\r\n")?;
        interim.flush()?;
    }
    let body = match framing {
        Framing::None => Vec::new(),
        Framing::Length(length) => read_exactly(reader, length)?,
        Framing::Chunked => read_chunked(reader)?,
    };
    Ok(Request {
        method,
        path,
        query,
        body,
        keep_alive,
    })
}

/// How a request's body is delimited.
enum Framing {
    None,
    Length(usize),
    Chunked,
}

impl Framing {
    fn of(headers: &[httparse::Header<'_>]) -> Result<Self, ReadError> {
        if let Some(coding) = header(headers, "transfer-encoding") {
            return if coding.trim().eq_ignore_ascii_case("chunked") {
                Ok(Self::Chunked)
            } else {
                Err(ReadError::Malformed("unsupported transfer coding"))
            };
        }
        let Some(length) = header(headers, "content-length") else {
            return Ok(Self::None);
        };
        let length: usize = length
            .trim()
            .parse()
            .map_err(|_| ReadError::Malformed("Content-Length is not a number"))?;
        if length > MAX_BODY_BYTES {
            return Err(ReadError::TooLarge("body"));
        }
        Ok(Self::Length(length))
    }
}

/// The value of the first header with this name, if it is text.
fn header<'a>(headers: &'a [httparse::Header<'_>], name: &str) -> Option<&'a str> {
    headers
        .iter()
        .find(|header| header.name.eq_ignore_ascii_case(name))
        .and_then(|header| std::str::from_utf8(header.value).ok())
}

/// Whether a comma-separated header value lists `token`.
fn has_token(value: &str, token: &str) -> bool {
    value
        .split(',')
        .any(|part| part.trim().eq_ignore_ascii_case(token))
}

/// Reads up to and including the blank line that ends the head.
fn read_head(reader: &mut impl BufRead) -> Result<Vec<u8>, ReadError> {
    let mut head = Vec::new();
    loop {
        let mut line = Vec::new();
        let read = read_line(reader, &mut line, MAX_HEAD_BYTES - head.len())?;
        if read == 0 {
            return Err(if head.is_empty() {
                ReadError::Closed
            } else {
                ReadError::Malformed("connection closed inside the head")
            });
        }
        // Blank lines before the request line are skipped, as RFC 9112
        // section 2.2 allows.
        if head.is_empty() && (line == b"\r\n" || line == b"\n") {
            continue;
        }
        head.extend_from_slice(&line);
        if line == b"\r\n" || line == b"\n" {
            return Ok(head);
        }
        if head.len() >= MAX_HEAD_BYTES {
            return Err(ReadError::TooLarge("head"));
        }
    }
}

/// Reads one line, its line ending included, of at most `limit` bytes.
/// Returns the bytes read; zero means the stream has ended.
fn read_line(
    reader: &mut impl BufRead,
    line: &mut Vec<u8>,
    limit: usize,
) -> Result<usize, ReadError> {
    loop {
        let available = reader.fill_buf()?;
        if available.is_empty() {
            return Ok(line.len());
        }
        let newline = available.iter().position(|byte| *byte == b'\n');
        let ended = newline.is_some();
        let taken = newline.map_or(available.len(), |newline| newline + 1);
        line.extend_from_slice(&available[..taken]);
        reader.consume(taken);
        if line.len() > limit {
            return Err(ReadError::TooLarge("head"));
        }
        if ended {
            return Ok(line.len());
        }
    }
}

fn read_exactly(reader: &mut impl BufRead, length: usize) -> Result<Vec<u8>, ReadError> {
    let mut body = vec![0; length];
    reader
        .read_exact(&mut body)
        .map_err(|error| closed_inside_body(&error))?;
    Ok(body)
}

fn closed_inside_body(error: &io::Error) -> ReadError {
    if error.kind() == io::ErrorKind::UnexpectedEof {
        ReadError::Malformed("connection closed inside the body")
    } else {
        ReadError::Io
    }
}

/// Reads a body in chunked transfer coding (RFC 9112, section 7.1).
/// Chunk extensions and trailers are read and dropped.
fn read_chunked(reader: &mut impl BufRead) -> Result<Vec<u8>, ReadError> {
    const MAX_LINE: usize = 4096;
    let mut body = Vec::new();
    loop {
        let mut line = Vec::new();
        if read_line(reader, &mut line, MAX_LINE)? == 0 {
            return Err(ReadError::Malformed("connection closed inside the body"));
        }
        let size = std::str::from_utf8(&line)
            .ok()
            .map(|text| text.split(';').next().unwrap_or_default().trim())
            .and_then(|digits| usize::from_str_radix(digits, 16).ok())
            .ok_or(ReadError::Malformed("chunk size is not a number"))?;
        if size == 0 {
            break;
        }
        if size > MAX_BODY_BYTES - body.len() {
            return Err(ReadError::TooLarge("body"));
        }
        let start = body.len();
        body.resize(start + size, 0);
        reader
            .read_exact(&mut body[start..])
            .map_err(|error| closed_inside_body(&error))?;
        let mut ending = Vec::new();
        read_line(reader, &mut ending, MAX_LINE)?;
        if ending != b"\r\n" && ending != b"\n" {
            return Err(ReadError::Malformed("chunk does not end with a line break"));
        }
    }
    // Trailers, up to the blank line.
    loop {
        let mut line = Vec::new();
        let read = read_line(reader, &mut line, MAX_LINE)?;
        if read == 0 || line == b"\r\n" || line == b"\n" {
            return Ok(body);
        }
    }
}

/// One response.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Response {
    pub(crate) status: u16,
    /// Headers beyond `Content-Length` and `Connection`, which are written
    /// from the body and from how the connection is to continue.
    pub(crate) headers: Vec<(&'static str, String)>,
    pub(crate) body: Vec<u8>,
}

impl Response {
    /// A response whose body is this JSON text.
    pub(crate) fn json(status: u16, body: impl Into<Vec<u8>>) -> Self {
        Self {
            status,
            headers: vec![("Content-Type", "application/json".to_owned())],
            body: body.into(),
        }
    }

    /// A response with no body.
    pub(crate) const fn empty(status: u16) -> Self {
        Self {
            status,
            headers: Vec::new(),
            body: Vec::new(),
        }
    }

    pub(crate) fn with_header(mut self, name: &'static str, value: impl Into<String>) -> Self {
        self.headers.push((name, value.into()));
        self
    }
}

/// Writes a response and flushes it. With `keep_alive` false the response
/// says the connection closes after it; closing is the caller's.
pub(crate) fn write_response(
    writer: &mut impl Write,
    response: &Response,
    keep_alive: bool,
) -> io::Result<()> {
    let mut head = String::new();
    let status = response.status;
    write!(head, "HTTP/1.1 {status} {}\r\n", reason(status)).expect("writing to a string");
    for (name, value) in &response.headers {
        write!(head, "{name}: {value}\r\n").expect("writing to a string");
    }
    // A 204 has no body and, by RFC 9110 section 8.6, no Content-Length.
    if status != 204 {
        write!(head, "Content-Length: {}\r\n", response.body.len()).expect("writing to a string");
    }
    let connection = if keep_alive { "keep-alive" } else { "close" };
    write!(head, "Connection: {connection}\r\n\r\n").expect("writing to a string");
    writer.write_all(head.as_bytes())?;
    if status != 204 {
        writer.write_all(&response.body)?;
    }
    writer.flush()
}

/// The reason phrase for a status the server sends (200, 204, or 400 to
/// 599). Clients do not read it; the common ones are named so that a trace
/// of the wire reads naturally.
const fn reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        204 => "No Content",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        408 => "Request Timeout",
        413 => "Content Too Large",
        429 => "Too Many Requests",
        431 => "Request Header Fields Too Large",
        500 => "Internal Server Error",
        502 => "Bad Gateway",
        503 => "Service Unavailable",
        504 => "Gateway Timeout",
        _ if status < 500 => "Client Error",
        _ => "Server Error",
    }
}

#[cfg(test)]
mod tests {
    use std::io::BufReader;

    use super::*;

    fn read(bytes: &[u8]) -> Result<Request, ReadError> {
        read_request(&mut BufReader::new(bytes), &mut Vec::new())
    }

    fn written(response: &Response, keep_alive: bool) -> String {
        let mut out = Vec::new();
        write_response(&mut out, response, keep_alive).unwrap();
        String::from_utf8(out).unwrap()
    }

    #[test]
    fn reads_a_request_with_a_content_length_body() {
        let request = read(
            b"POST /v1/chat/completions HTTP/1.1\r\nHost: x\r\nContent-Length: 13\r\n\r\n{\"model\":\"m\"}",
        )
        .unwrap();
        assert_eq!(request.method, "POST");
        assert_eq!(request.path, "/v1/chat/completions");
        assert_eq!(request.query, None);
        assert_eq!(request.body, b"{\"model\":\"m\"}");
        assert!(request.keep_alive);
    }

    #[test]
    fn reads_a_request_with_no_body() {
        let request = read(b"GET /health HTTP/1.1\r\nHost: x\r\n\r\n").unwrap();
        assert_eq!(request.method, "GET");
        assert_eq!(request.body, b"");
    }

    #[test]
    fn separates_the_query_from_the_path() {
        let request = read(b"GET /__mock/requests?model=mock/a HTTP/1.1\r\n\r\n").unwrap();
        assert_eq!(request.path, "/__mock/requests");
        assert_eq!(request.query.as_deref(), Some("model=mock/a"));
    }

    #[test]
    fn reads_a_chunked_body_with_extensions_and_trailers() {
        let request = read(
            b"POST / HTTP/1.1\r\nTransfer-Encoding: chunked\r\n\r\n4;ext=1\r\nWiki\r\n5\r\npedia\r\n0\r\nTrailer: x\r\n\r\n",
        )
        .unwrap();
        assert_eq!(request.body, b"Wikipedia");
    }

    #[test]
    fn reads_two_requests_one_after_another_on_one_connection() {
        let bytes: &[u8] =
            b"POST /a HTTP/1.1\r\nContent-Length: 2\r\n\r\nhiGET /b HTTP/1.1\r\n\r\n";
        let mut reader = BufReader::new(bytes);
        let first = read_request(&mut reader, &mut Vec::new()).unwrap();
        let second = read_request(&mut reader, &mut Vec::new()).unwrap();
        assert_eq!(
            (first.path.as_str(), first.body.as_slice()),
            ("/a", &b"hi"[..])
        );
        assert_eq!(second.path, "/b");
        assert!(matches!(
            read_request(&mut reader, &mut Vec::new()),
            Err(ReadError::Closed)
        ));
    }

    #[test]
    fn reads_a_chunked_request_followed_by_another() {
        let bytes: &[u8] = b"POST /a HTTP/1.1\r\nTransfer-Encoding: chunked\r\n\r\n2\r\nhi\r\n0\r\n\r\nGET /b HTTP/1.1\r\n\r\n";
        let mut reader = BufReader::new(bytes);
        assert_eq!(
            read_request(&mut reader, &mut Vec::new()).unwrap().body,
            b"hi"
        );
        assert_eq!(
            read_request(&mut reader, &mut Vec::new()).unwrap().path,
            "/b"
        );
    }

    #[test]
    fn reads_a_head_that_arrives_a_byte_at_a_time() {
        let bytes: &[u8] = b"POST /a HTTP/1.1\r\nContent-Length: 2\r\n\r\nhi";
        let mut reader = BufReader::with_capacity(1, bytes);
        let request = read_request(&mut reader, &mut Vec::new()).unwrap();
        assert_eq!(request.body, b"hi");
    }

    #[test]
    fn answers_expect_continue_before_reading_the_body() {
        let bytes: &[u8] =
            b"POST / HTTP/1.1\r\nExpect: 100-continue\r\nContent-Length: 2\r\n\r\nhi";
        let mut interim = Vec::new();
        let request = read_request(&mut BufReader::new(bytes), &mut interim).unwrap();
        assert_eq!(interim, b"HTTP/1.1 100 Continue\r\n\r\n");
        assert_eq!(request.body, b"hi");
    }

    #[test]
    fn sends_no_interim_response_unless_asked() {
        let bytes: &[u8] = b"POST / HTTP/1.1\r\nContent-Length: 2\r\n\r\nhi";
        let mut interim = Vec::new();
        read_request(&mut BufReader::new(bytes), &mut interim).unwrap();
        assert_eq!(interim, b"");
    }

    #[test]
    fn keeps_the_connection_as_the_client_asks() {
        let keep = |head: &str| read(head.as_bytes()).unwrap().keep_alive;
        assert!(keep("GET / HTTP/1.1\r\n\r\n"));
        assert!(!keep("GET / HTTP/1.1\r\nConnection: close\r\n\r\n"));
        assert!(!keep(
            "GET / HTTP/1.1\r\nConnection: Upgrade, Close\r\n\r\n"
        ));
        assert!(!keep("GET / HTTP/1.0\r\n\r\n"));
        assert!(keep("GET / HTTP/1.0\r\nConnection: keep-alive\r\n\r\n"));
    }

    #[test]
    fn reads_header_names_in_any_case() {
        let request = read(b"POST / HTTP/1.1\r\ncontent-LENGTH: 2\r\n\r\nhi").unwrap();
        assert_eq!(request.body, b"hi");
    }

    #[test]
    fn skips_blank_lines_before_the_request_line() {
        assert_eq!(read(b"\r\n\r\nGET /a HTTP/1.1\r\n\r\n").unwrap().path, "/a");
    }

    #[test]
    fn reports_a_connection_closed_before_any_request() {
        assert!(matches!(read(b""), Err(ReadError::Closed)));
    }

    #[test]
    fn refuses_what_is_not_http() {
        assert!(matches!(
            read(b"hello there\r\n\r\n"),
            Err(ReadError::Malformed(_))
        ));
    }

    #[test]
    fn refuses_a_head_cut_short() {
        assert!(matches!(
            read(b"GET / HTTP/1.1\r\nHost: x\r\n"),
            Err(ReadError::Malformed(_))
        ));
    }

    #[test]
    fn refuses_a_body_cut_short() {
        assert!(matches!(
            read(b"POST / HTTP/1.1\r\nContent-Length: 10\r\n\r\nhi"),
            Err(ReadError::Malformed(_))
        ));
        assert!(matches!(
            read(b"POST / HTTP/1.1\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nhi"),
            Err(ReadError::Malformed(_))
        ));
    }

    #[test]
    fn refuses_a_content_length_that_is_not_a_number() {
        for length in ["ten", "-1", "1.5", ""] {
            let head = format!("POST / HTTP/1.1\r\nContent-Length: {length}\r\n\r\n");
            assert!(
                matches!(read(head.as_bytes()), Err(ReadError::Malformed(_))),
                "{length}"
            );
        }
    }

    #[test]
    fn refuses_a_chunk_size_that_is_not_a_number() {
        assert!(matches!(
            read(b"POST / HTTP/1.1\r\nTransfer-Encoding: chunked\r\n\r\nzz\r\nhi\r\n0\r\n\r\n"),
            Err(ReadError::Malformed(_))
        ));
    }

    #[test]
    fn refuses_a_chunk_longer_than_its_size() {
        assert!(matches!(
            read(b"POST / HTTP/1.1\r\nTransfer-Encoding: chunked\r\n\r\n2\r\nhiya\r\n0\r\n\r\n"),
            Err(ReadError::Malformed(_))
        ));
    }

    #[test]
    fn refuses_a_transfer_coding_it_does_not_read() {
        assert!(matches!(
            read(b"POST / HTTP/1.1\r\nTransfer-Encoding: gzip, chunked\r\n\r\n"),
            Err(ReadError::Malformed(_))
        ));
    }

    #[test]
    fn refuses_a_head_over_the_limit() {
        let mut head = b"GET / HTTP/1.1\r\n".to_vec();
        head.extend(format!("X-Long: {}\r\n\r\n", "a".repeat(MAX_HEAD_BYTES)).bytes());
        assert!(matches!(read(&head), Err(ReadError::TooLarge("head"))));
    }

    #[test]
    fn refuses_a_head_of_many_short_lines_over_the_limit() {
        let mut head = b"GET / HTTP/1.1\r\n".to_vec();
        for _ in 0..(MAX_HEAD_BYTES / 8) {
            head.extend_from_slice(b"X-A: bcd\r\n");
        }
        head.extend_from_slice(b"\r\n");
        assert!(matches!(read(&head), Err(ReadError::TooLarge(_))));
    }

    #[test]
    fn refuses_more_headers_than_the_limit() {
        let mut head = b"GET / HTTP/1.1\r\n".to_vec();
        for _ in 0..=MAX_HEADERS {
            head.extend_from_slice(b"X: y\r\n");
        }
        head.extend_from_slice(b"\r\n");
        assert!(matches!(read(&head), Err(ReadError::TooLarge("headers"))));
    }

    #[test]
    fn refuses_a_declared_body_over_the_limit_without_reading_it() {
        let head = format!(
            "POST / HTTP/1.1\r\nContent-Length: {}\r\n\r\n",
            MAX_BODY_BYTES + 1
        );
        assert!(matches!(
            read(head.as_bytes()),
            Err(ReadError::TooLarge("body"))
        ));
    }

    #[test]
    fn refuses_a_chunk_over_the_limit_without_reading_it() {
        let head = format!(
            "POST / HTTP/1.1\r\nTransfer-Encoding: chunked\r\n\r\n{:x}\r\n",
            MAX_BODY_BYTES + 1
        );
        assert!(matches!(
            read(head.as_bytes()),
            Err(ReadError::TooLarge("body"))
        ));
    }

    #[test]
    fn writes_a_json_response_with_its_length() {
        let text = written(&Response::json(200, "{\"a\":1}"), true);
        assert_eq!(
            text,
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 7\r\nConnection: keep-alive\r\n\r\n{\"a\":1}"
        );
    }

    #[test]
    fn writes_extra_headers_and_says_when_the_connection_closes() {
        let response = Response::json(429, "{}").with_header("Retry-After", "2");
        let text = written(&response, false);
        assert!(text.starts_with("HTTP/1.1 429 Too Many Requests\r\n"));
        assert!(text.contains("\r\nRetry-After: 2\r\n"));
        assert!(text.contains("\r\nConnection: close\r\n\r\n"));
    }

    #[test]
    fn writes_a_204_with_no_length_and_no_body() {
        let text = written(&Response::empty(204), true);
        assert_eq!(
            text,
            "HTTP/1.1 204 No Content\r\nConnection: keep-alive\r\n\r\n"
        );
    }

    #[test]
    fn writes_an_empty_body_with_a_zero_length() {
        let text = written(&Response::empty(404), true);
        assert!(text.contains("\r\nContent-Length: 0\r\n"));
    }

    #[test]
    fn names_a_reason_for_every_status_a_fault_may_state() {
        for status in 400..=599 {
            assert_ne!(reason(status), "");
        }
        assert_eq!(reason(418), "Client Error");
        assert_eq!(reason(599), "Server Error");
    }

    #[test]
    fn a_written_response_is_read_back_by_a_client_parser() {
        let text = written(&Response::json(503, "{\"error\":{}}"), false);
        let mut headers = [httparse::EMPTY_HEADER; 8];
        let mut response = httparse::Response::new(&mut headers);
        let status = response.parse(text.as_bytes()).unwrap();
        assert!(status.is_complete());
        assert_eq!(response.code, Some(503));
        assert_eq!(&text.as_bytes()[status.unwrap()..], b"{\"error\":{}}");
    }
}
