//! Test doubles for `CommandHost`.

use std::collections::HashMap;
use std::sync::Mutex;

use crate::{Command, CommandHost, Output, Process, PtyChannel, Result, ShellError};

#[derive(Debug, Clone)]
pub enum FakeReply {
    Ok(Output),
    NotFound,
    Timeout,
}

#[derive(Debug, Clone)]
pub struct FakeSpawn {
    pub stdout: Vec<u8>,
    pub output: Output,
}

#[derive(Default)]
pub struct FakeHost {
    spawns: Mutex<HashMap<Vec<String>, FakeSpawn>>,
    stdins: std::sync::Arc<Mutex<HashMap<Vec<String>, Vec<u8>>>>,
    replies: Mutex<HashMap<Vec<String>, FakeReply>>,
    calls: Mutex<Vec<Vec<String>>>,
}

impl FakeHost {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn reply(&self, argv: &[&str], reply: FakeReply) {
        let key = argv.iter().map(|s| s.to_string()).collect();
        self.replies.lock().unwrap().insert(key, reply);
    }

    /// `spawn(argv)` yields `stdout`, then finishes with `output`, once its stdin is closed.
    pub fn reply_spawn(&self, argv: &[&str], stdout: &[u8], output: Output) {
        let key = argv.iter().map(|s| s.to_string()).collect();
        self.spawns.lock().unwrap().insert(
            key,
            FakeSpawn {
                stdout: stdout.to_vec(),
                output,
            },
        );
    }

    /// What was written to the stdin of `spawn(argv)`, once that stdin was closed.
    pub fn stdin_of(&self, argv: &[&str]) -> Option<Vec<u8>> {
        let key: Vec<String> = argv.iter().map(|s| s.to_string()).collect();
        self.stdins.lock().unwrap().get(&key).cloned()
    }

    /// Every argv passed to exec, spawn or open_pty, in order.
    pub fn calls(&self) -> Vec<Vec<String>> {
        self.calls.lock().unwrap().clone()
    }
}

#[async_trait::async_trait]
impl CommandHost for FakeHost {
    async fn exec(&self, cmd: &Command) -> Result<Output> {
        self.calls.lock().unwrap().push(cmd.argv.clone());
        let reply = self.replies.lock().unwrap().get(&cmd.argv).cloned();
        match reply {
            Some(FakeReply::Ok(out)) => Ok(out),
            Some(FakeReply::Timeout) => Err(ShellError::Timeout(cmd.timeout)),
            Some(FakeReply::NotFound) | None => Err(ShellError::NotFound(
                cmd.argv.first().cloned().unwrap_or_default(),
            )),
        }
    }

    async fn open_pty(&self, argv: &[String], _cols: u16, _rows: u16) -> Result<PtyChannel> {
        self.calls.lock().unwrap().push(argv.to_vec());
        Err(ShellError::Transport("fake".into()))
    }

    async fn spawn(&self, argv: &[String]) -> Result<Process> {
        self.calls.lock().unwrap().push(argv.to_vec());
        let Some(script) = self.spawns.lock().unwrap().get(argv).cloned() else {
            return Err(ShellError::NotFound(
                argv.first().cloned().unwrap_or_default(),
            ));
        };
        let (stdin, mut stdin_rx) = tokio::io::duplex(64 * 1024);
        let store = self.stdins.clone();
        let key = argv.to_vec();
        let collector = tokio::spawn(async move {
            let mut buf = Vec::new();
            let _ = tokio::io::AsyncReadExt::read_to_end(&mut stdin_rx, &mut buf).await;
            store.lock().unwrap().insert(key, buf);
        });
        let output = script.output;
        Ok(Process {
            stdin: Some(Box::new(stdin)),
            stdout: Box::new(std::io::Cursor::new(script.stdout)),
            done: Box::pin(async move {
                let _ = collector.await;
                Ok(output)
            }),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn replies_and_records_calls() {
        let host = FakeHost::new();
        let out = Output {
            status: Some(0),
            stdout: b"Docker version 27".to_vec(),
            stderr: vec![],
        };
        host.reply(&["docker", "--version"], FakeReply::Ok(out.clone()));
        let got = host
            .exec(&Command::new(["docker", "--version"]))
            .await
            .unwrap();
        assert_eq!(got, out);
        let err = host.exec(&Command::new(["nope"])).await.unwrap_err();
        assert!(matches!(err, ShellError::NotFound(p) if p == "nope"));
        assert_eq!(
            host.calls(),
            vec![
                vec!["docker".to_string(), "--version".into()],
                vec!["nope".to_string()]
            ]
        );
    }

    #[tokio::test]
    async fn timeout_reply_and_pty_error() {
        let host = FakeHost::new();
        host.reply(&["slow"], FakeReply::Timeout);
        let err = host.exec(&Command::new(["slow"])).await.unwrap_err();
        assert!(matches!(err, ShellError::Timeout(_)));
        let err = host.open_pty(&["sh".into()], 80, 24).await.err().unwrap();
        assert!(matches!(err, ShellError::Transport(_)));
        assert_eq!(host.calls().len(), 2);
    }
}
