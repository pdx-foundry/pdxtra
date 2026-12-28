use flate2::{Compression, write::GzEncoder};
use std::{
    io::{BufRead, BufReader, Write},
    net::TcpListener,
    thread,
};
pub const PIN: &str = "9296c55fd21ec9535fdddc3b02cb47a5be4406fc";

pub const VALID: &str = "types = { type[custom] = { path = game/common/custom } }";
pub const RULE: &str = "config/nested/test.cwt";
pub const DOC: &str = "script-docs/v4.6.0/effects.log";

pub fn archive(revision: &str, files: &[(&str, &str)]) -> Vec<u8> {
    let mut tar = tar::Builder::new(GzEncoder::new(Vec::new(), Compression::fast()));
    for (name, text) in files {
        let mut header = tar::Header::new_gnu();
        header.set_size(text.len() as u64);
        header.set_cksum();
        let path = format!("cwtools-stellaris-config-{revision}/{name}");
        tar.append_data(&mut header, path, text.as_bytes()).unwrap();
    }
    tar.into_inner().unwrap().finish().unwrap()
}

pub fn respond_once(server: TcpListener, body: Vec<u8>) -> thread::JoinHandle<()> {
    thread::spawn(move || {
        let (mut stream, _) = server.accept().unwrap();
        let request = BufReader::new(&stream)
            .lines()
            .map(Result::unwrap)
            .take_while(|s| !s.is_empty())
            .collect::<Vec<_>>();
        write!(
            stream,
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n",
            body.len()
        )
        .unwrap();
        stream.write_all(&body).unwrap();
        assert_eq!(request[0], format!("GET /rules/{PIN} HTTP/1.1"));
        for header in &request[1..] {
            let (name, _) = header.split_once(':').unwrap();
            assert!(
                matches!(
                    name.to_ascii_lowercase().as_str(),
                    "host" | "user-agent" | "accept" | "accept-encoding"
                ),
                "{header}"
            );
        }
    })
}
