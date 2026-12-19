//! Kaylee Finance's read service, asked over its Unix socket for the `kaylee_finance_*` tools.
//!
//! This server never sees the Redbark key or the database. It can only ask the questions the read service answers,
//! one JSON line each way, and the service checks every parameter again itself. The service answers only the
//! owner's user, which this server runs as. Its answers, and its refusals, are passed on as they are.

use std::{path::PathBuf, time::Duration};

use serde_json::Value;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::UnixStream,
};

use crate::{Result, refuse};

/// The most an answer may be. 500 transactions are far less.
const MOST: u64 = 8 * 1024 * 1024;
const TIME_TO_CONNECT: Duration = Duration::from_secs(5);
const TIME_TO_ANSWER: Duration = Duration::from_secs(40);

#[derive(Clone)]
pub struct Finance {
    socket: PathBuf,
}

impl Finance {
    pub fn new(socket: PathBuf) -> Finance {
        Finance { socket }
    }

    /// One question: `{"query": KIND, ...}`. The answer's data, or the service's reason for refusing.
    pub async fn ask(&self, question: Value) -> Result<Value> {
        let down = "Kaylee Finance's read service is not running on the host (kaylee status finance shows why)";
        let mut stream = match tokio::time::timeout(TIME_TO_CONNECT, UnixStream::connect(&self.socket)).await {
            Ok(Ok(stream)) => stream,
            _ => return refuse(down),
        };
        let mut line = serde_json::to_vec(&question).expect("questions are plain data");
        line.push(b'\n');
        let mut answer = Vec::new();
        let exchange = async {
            stream.write_all(&line).await?;
            stream.shutdown().await?;
            (&mut stream).take(MOST + 1).read_to_end(&mut answer).await
        };
        match tokio::time::timeout(TIME_TO_ANSWER, exchange).await {
            Ok(Ok(_)) => {}
            Ok(Err(_)) => return refuse(down),
            Err(_) => return refuse("Kaylee Finance's read service took too long to answer"),
        }
        if answer.is_empty() {
            return refuse(
                "Kaylee Finance's read service hung up: it answers only the user that owner_uid names in \
                 /etc/kaylee/finance.toml, and that file must be usable (kaylee status finance)",
            );
        }
        if answer.len() as u64 > MOST {
            return refuse("Kaylee Finance's answer was too long");
        }
        match serde_json::from_slice::<Value>(&answer) {
            Ok(Value::Object(mut fields)) => match (fields.remove("ok"), fields.remove("error")) {
                (Some(data), None) => Ok(data),
                (None, Some(Value::String(why))) => refuse(why),
                _ => refuse("Kaylee Finance's read service gave an answer of the wrong shape"),
            },
            _ => refuse("Kaylee Finance's read service gave an answer of the wrong shape"),
        }
    }
}
