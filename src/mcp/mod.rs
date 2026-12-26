pub mod server;
pub mod tools_schema;

use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::Arc;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::{mpsc, oneshot, Mutex};

use crate::mcp::server::McpServer;

pub struct StdioSender {
    tx: mpsc::UnboundedSender<String>,
    next_id: AtomicI64,
    pending: Mutex<HashMap<i64, oneshot::Sender<Value>>>,
}

impl StdioSender {
    pub fn new(tx: mpsc::UnboundedSender<String>) -> Self {
        Self {
            tx,
            next_id: AtomicI64::new(1),
            pending: Mutex::new(HashMap::new()),
        }
    }

    pub fn send_json(&self, msg: &Value) {
        if let Ok(line) = serde_json::to_string(msg) {
            let _ = self.tx.send(line);
        }
    }

    pub fn send_progress(&self, token: Option<&Value>, progress: f64, total: f64) {
        let Some(tok) = token else {
            return;
        };
        let notif = json!({
            "jsonrpc": "2.0",
            "method": "notifications/progress",
            "params": {
                "progressToken": tok,
                "progress": progress,
                "total": total,
            }
        });
        self.send_json(&notif);
    }

    pub async fn send_request(&self, method: &str, params: Value) -> Result<Value, String> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        self.pending.lock().await.insert(id, tx);
        let req = json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params,
        });
        self.send_json(&req);

        match tokio::time::timeout(std::time::Duration::from_secs(120), rx).await {
            Ok(Ok(resp)) => {
                if let Some(err) = resp.get("error") {
                    Err(err.to_string())
                } else {
                    Ok(resp.get("result").cloned().unwrap_or(Value::Null))
                }
            }
            Ok(Err(_)) => Err("Client closed connection before answering request".into()),
            Err(_) => {
                self.pending.lock().await.remove(&id);
                Err(format!("Client did not respond to {method} in time"))
            }
        }
    }

    pub async fn resolve_response(&self, msg: Value) {
        if let Some(id) = msg.get("id").and_then(Value::as_i64)
            && let Some(tx) = self.pending.lock().await.remove(&id)
        {
            let _ = tx.send(msg);
        }
    }
}

/// Run the MCP server over arbitrary AsyncRead + AsyncWrite (stdio in production, duplex streams in tests).
pub async fn serve_io<R, W>(server: Arc<McpServer>, reader: R, mut writer: W) -> std::io::Result<()>
where
    R: tokio::io::AsyncRead + Unpin,
    W: tokio::io::AsyncWrite + Unpin + Send + 'static,
{
    let (tx, mut rx) = mpsc::unbounded_channel::<String>();
    let sender = Arc::new(StdioSender::new(tx));

    let write_task = tokio::spawn(async move {
        while let Some(line) = rx.recv().await {
            if writer.write_all(line.as_bytes()).await.is_err() {
                break;
            }
            if writer.write_all(b"\n").await.is_err() {
                break;
            }
            if writer.flush().await.is_err() {
                break;
            }
        }
    });

    let mut lines = BufReader::new(reader).lines();
    while let Ok(Some(line)) = lines.next_line().await {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let msg: Value = match serde_json::from_str(trimmed) {
            Ok(v) => v,
            Err(e) => {
                let err = json!({
                    "jsonrpc": "2.0",
                    "id": Value::Null,
                    "error": { "code": -32700, "message": format!("Parse error: {e}") }
                });
                sender.send_json(&err);
                continue;
            }
        };

        // Distinguish responses to server-initiated requests from client requests/notifications
        if msg.get("method").is_none() && msg.get("id").is_some() {
            sender.resolve_response(msg).await;
            continue;
        }

        let srv = Arc::clone(&server);
        let snd = Arc::clone(&sender);
        tokio::spawn(async move {
            if let Some(response) = srv.handle_message(msg, Arc::clone(&snd)).await {
                snd.send_json(&response);
            }
        });
    }

    drop(sender);
    let _ = write_task.await;
    server.shutdown().await;
    Ok(())
}

pub async fn serve_stdio(server: Arc<McpServer>) -> std::io::Result<()> {
    serve_io(server, tokio::io::stdin(), tokio::io::stdout()).await
}
