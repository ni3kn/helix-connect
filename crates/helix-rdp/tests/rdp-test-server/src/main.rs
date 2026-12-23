//! `rdp-test-server <tls|hybrid> <user> <password>`: listens on 127.0.0.1 (a free port),
//! prints `LISTENING <port>`, then one line per input event (`INPUT ...`) and per closed
//! connection (`CLOSED`). One certificate per process.

use rdp_test_server::{Sec, build};
use tokio::net::TcpListener;

#[tokio::main]
async fn main() {
    let args: Vec<String> = std::env::args().collect();
    let sec = if args[1] == "hybrid" {
        Sec::Hybrid
    } else {
        Sec::Tls
    };
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let port = listener.local_addr().expect("local addr").port();
    let (mut server, mut events) = build(sec, &args[2], &args[3], ([127, 0, 0, 1], port).into());
    tokio::spawn(async move {
        while let Some(event) = events.recv().await {
            println!("INPUT {event:?}");
        }
    });
    println!("LISTENING {port}");
    loop {
        let (stream, _) = listener.accept().await.expect("accept");
        let _ = server.run_connection(stream).await;
        println!("CLOSED");
    }
}
