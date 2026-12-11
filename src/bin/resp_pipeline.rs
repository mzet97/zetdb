use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::Barrier;

use zetdb::config::Config;
use zetdb::server::tcp::run_server;
use zetdb::storage::dashmap_engine::DashMapEngine;

const KEYSPACE: u64 = 100_000;

fn find_available_port() -> u16 {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.local_addr().unwrap().port()
}

fn append_bulk(output: &mut Vec<u8>, value: &[u8]) {
    output.extend_from_slice(b"$");
    let mut number = itoa::Buffer::new();
    output.extend_from_slice(number.format(value.len()).as_bytes());
    output.extend_from_slice(b"\r\n");
    output.extend_from_slice(value);
    output.extend_from_slice(b"\r\n");
}

fn append_command(output: &mut Vec<u8>, args: &[&[u8]]) {
    output.extend_from_slice(b"*");
    let mut number = itoa::Buffer::new();
    output.extend_from_slice(number.format(args.len()).as_bytes());
    output.extend_from_slice(b"\r\n");
    for arg in args {
        append_bulk(output, arg);
    }
}

fn build_batch(operation: &str, size: usize, next_key: &mut u64, output: &mut Vec<u8>) {
    output.clear();
    let mut key = Vec::with_capacity(24);
    for _ in 0..size {
        let id = *next_key % KEYSPACE;
        *next_key += 1;
        key.clear();
        key.extend_from_slice(match operation {
            "INCR" => b"incr:" as &[u8],
            _ => b"bench:" as &[u8],
        });
        let mut number = itoa::Buffer::new();
        key.extend_from_slice(number.format(id).as_bytes());

        match operation {
            "PING" => append_command(output, &[b"PING"]),
            "SET" => append_command(output, &[b"SET", &key, b"v"]),
            "GET" => append_command(output, &[b"GET", &key]),
            "DEL" => append_command(output, &[b"DEL", &key]),
            "INCR" => append_command(output, &[b"INCR", &key]),
            _ => unreachable!("unknown operation {operation}"),
        }
    }
}

fn response_frame_len(buffer: &[u8]) -> Option<usize> {
    let line_end = buffer.windows(2).position(|pair| pair == b"\r\n")?;
    match buffer.first()? {
        b'+' | b'-' | b':' => Some(line_end + 2),
        b'$' => {
            let length = std::str::from_utf8(&buffer[1..line_end])
                .ok()?
                .parse::<isize>()
                .ok()?;
            if length == -1 {
                return Some(line_end + 2);
            }
            let length = usize::try_from(length).ok()?;
            let frame_end = line_end
                .checked_add(2)?
                .checked_add(length)?
                .checked_add(2)?;
            (buffer.len() >= frame_end).then_some(frame_end)
        }
        _ => None,
    }
}

fn response_is_valid(operation: &str, frame: &[u8]) -> bool {
    match operation {
        "PING" => frame == b"+PONG\r\n",
        "SET" => frame == b"+OK\r\n",
        "GET" => frame == b"$1\r\nv\r\n",
        "DEL" => frame == b":0\r\n" || frame == b":1\r\n",
        "INCR" => frame
            .strip_prefix(b":")
            .and_then(|integer| integer.strip_suffix(b"\r\n"))
            .is_some_and(|integer| !integer.is_empty() && integer.iter().all(u8::is_ascii_digit)),
        _ => false,
    }
}

async fn read_batch(
    stream: &mut TcpStream,
    buffer: &mut Vec<u8>,
    expected: usize,
    operation: &str,
) -> Result<(), String> {
    let mut responses = 0usize;
    let mut consumed = 0usize;
    let mut incoming = [0u8; 64 * 1024];

    while responses < expected {
        if let Some(frame_len) = response_frame_len(&buffer[consumed..]) {
            if !response_is_valid(operation, &buffer[consumed..consumed + frame_len]) {
                return Err(format!("invalid RESP frame for {operation}"));
            }
            consumed += frame_len;
            responses += 1;
            continue;
        }

        if consumed > 0 {
            buffer.drain(..consumed);
            consumed = 0;
        }
        let length = stream
            .read(&mut incoming)
            .await
            .map_err(|error| error.to_string())?;
        if length == 0 {
            return Err("connection closed before the pipeline replies arrived".into());
        }
        buffer.extend_from_slice(&incoming[..length]);
    }

    if consumed > 0 {
        buffer.drain(..consumed);
    }
    Ok(())
}

async fn populate(addr: &str) -> Result<(), String> {
    let mut stream = TcpStream::connect(addr)
        .await
        .map_err(|error| error.to_string())?;
    let mut read_buffer = Vec::with_capacity(64 * 1024);
    let mut batch = Vec::with_capacity(64 * 1024);
    let mut next_key = 0;

    for _ in 0..KEYSPACE / 500 {
        build_batch("SET", 500, &mut next_key, &mut batch);
        stream
            .write_all(&batch)
            .await
            .map_err(|error| error.to_string())?;
        read_batch(&mut stream, &mut read_buffer, 500, "SET").await?;
    }
    Ok(())
}

async fn run_operation(
    addr: &str,
    operation: &'static str,
    clients: usize,
    pipeline_size: usize,
    duration: Duration,
) -> (u64, u64, Duration) {
    if operation == "GET" || operation == "DEL" {
        populate(addr).await.expect("prepopulate keys");
    }

    let operations = Arc::new(AtomicU64::new(0));
    let errors = Arc::new(AtomicU64::new(0));
    let running = Arc::new(AtomicBool::new(true));
    let ready = Arc::new(Barrier::new(clients + 1));
    let mut tasks = Vec::with_capacity(clients);

    for client_id in 0..clients {
        let addr = addr.to_owned();
        let operations = operations.clone();
        let errors = errors.clone();
        let running = running.clone();
        let ready = ready.clone();

        tasks.push(tokio::spawn(async move {
            let Ok(mut stream) = TcpStream::connect(addr).await else {
                errors.fetch_add(1, Ordering::Relaxed);
                return;
            };
            stream.set_nodelay(true).ok();
            let mut read_buffer = Vec::with_capacity(pipeline_size * 16);
            let mut batch = Vec::with_capacity(pipeline_size * 80);
            let mut next_key = (client_id as u64) * 1000;
            ready.wait().await;

            while running.load(Ordering::Relaxed) {
                build_batch(operation, pipeline_size, &mut next_key, &mut batch);
                if stream.write_all(&batch).await.is_err() {
                    errors.fetch_add(pipeline_size as u64, Ordering::Relaxed);
                    break;
                }
                match read_batch(&mut stream, &mut read_buffer, pipeline_size, operation).await {
                    Ok(()) => {
                        operations.fetch_add(pipeline_size as u64, Ordering::Relaxed);
                    }
                    Err(_) => {
                        errors.fetch_add(pipeline_size as u64, Ordering::Relaxed);
                        break;
                    }
                };
            }
        }));
    }

    ready.wait().await;
    let start = Instant::now();
    tokio::time::sleep(duration).await;
    running.store(false, Ordering::Relaxed);
    for task in tasks {
        let _ = task.await;
    }

    (
        operations.load(Ordering::Relaxed),
        errors.load(Ordering::Relaxed),
        start.elapsed(),
    )
}

#[tokio::main]
async fn main() {
    let port = find_available_port();
    let addr = format!("127.0.0.1:{port}");
    let config = Config {
        bind_addr: "127.0.0.1".into(),
        port,
        read_timeout_secs: 300,
        write_timeout_secs: 0,
        metrics_enabled: false,
        ..Default::default()
    };
    let engine = Arc::new(DashMapEngine::new());
    let server_engine = engine.clone();
    tokio::spawn(async move {
        let _ = run_server(config, server_engine, None).await;
    });
    tokio::time::sleep(Duration::from_millis(100)).await;

    println!("ZetDB RESP pipeline saturation; native Rust generator");
    println!("Each sample runs 2 seconds; every response is parsed and validated.");
    println!("operation | clients | pipeline | responses | errors | ops/s");
    for operation in ["PING", "SET", "GET", "DEL", "INCR"] {
        let configs: &[(usize, usize)] = match operation {
            "PING" | "DEL" => &[
                (8, 100),
                (16, 500),
                (32, 500),
                (64, 500),
                (128, 500),
                (256, 500),
            ],
            _ => &[(8, 100), (16, 500), (32, 500), (64, 500)],
        };
        for &(clients, pipeline_size) in configs {
            let (ops, errors, elapsed) = run_operation(
                &addr,
                operation,
                clients,
                pipeline_size,
                Duration::from_secs(2),
            )
            .await;
            println!(
                "{operation:>9} | {clients:>7} | {pipeline_size:>8} | {ops:>9} | {errors:>6} | {:>10.0}",
                ops as f64 / elapsed.as_secs_f64(),
            );
        }
    }
}
