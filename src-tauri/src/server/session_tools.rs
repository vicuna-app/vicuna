use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::Duration,
};

use serde_json::{Value, json};

use super::{BridgeState, actions, chat, persist, turns};
use crate::server_store;

struct RemovedTurn {
    index: usize,
    messages: Vec<Value>,
}

#[derive(Default)]
struct RedoStack {
    revision: i64,
    turns: Vec<RemovedTurn>,
}

#[derive(Default)]
pub(super) struct RedoHistory(Mutex<HashMap<String, RedoStack>>);

impl RedoHistory {
    pub(super) fn clear(&self, id: &str) {
        self.0.lock().unwrap().remove(id);
    }

    pub(super) fn decorate(&self, chat: &mut Value) {
        if let (Some(id), Some(revision)) = (chat["id"].as_str(), chat["rev"].as_i64()) {
            let history = self.0.lock().unwrap();
            chat["canRedo"] =
                json!(history.get(id).is_some_and(|stack| {
                    stack.revision == revision && !stack.turns.is_empty()
                }));
        }
    }
}

async fn work_chat(st: &BridgeState, id: &str, args: &Value) -> Result<Value, String> {
    actions::idle(st, id)?;
    let chat = actions::load(st, id).await?;
    if chat["mode"] != "work" {
        return Err("This action requires a Work session.".into());
    }
    if args["baseRev"].is_i64() && args["baseRev"] != chat["rev"] {
        return Err(format!(
            "{}: Session changed — try again.",
            super::SESSION_CHANGED
        ));
    }
    Ok(chat)
}

fn transcript(chat: &Value) -> Vec<Value> {
    chat["messages"].as_array().cloned().unwrap_or_default()
}

pub(super) async fn clear_context(st: &Arc<BridgeState>, args: &Value) -> Result<Value, String> {
    let id = super::arg_str(args, "id")?;
    let _write = st.chat_lock.lock().await;
    let chat = work_chat(st, &id, args).await?;
    let mut messages = transcript(&chat);
    if persist::context_start_index(&messages) == messages.len() {
        return Ok(json!({"notice": "There is no context to clear."}));
    }
    let mut marker = json!({"role": "assistant", "content": "", "contextCleared": true});
    persist::stamp_message(&mut marker, turns::now_ms());
    messages.push(marker);
    let db = st.db.as_ref().ok_or("no server db")?;
    server_store::write_messages(db, &id, &messages, None).await?;
    st.redo_history.clear(&id);
    result(st, &id, None).await
}

pub(super) async fn compact(st: &Arc<BridgeState>, args: &Value) -> Result<Value, String> {
    let id = super::arg_str(args, "id")?;
    let model = super::arg_str(args, "model")?;
    let (original, visible) = {
        let _write = st.chat_lock.lock().await;
        let original = transcript(&work_chat(st, &id, args).await?);
        if original.is_empty() {
            return Ok(json!({"notice": "Nothing to compact — the session has no messages yet."}));
        }
        let visible = persist::compacted_history(&original);
        if visible.is_empty() {
            return Ok(json!({"notice": "There are no messages in the current context."}));
        }
        if visible.len() <= 1 && original.iter().any(|msg| msg["summary"] == true) {
            return Ok(json!({"notice": "Already compacted — send more messages first."}));
        }
        (original, visible)
    };
    let summary = tokio::time::timeout(
        Duration::from_secs(110),
        chat::summarize(st, &model, args["openRouterApiKey"].as_str(), &visible),
    )
    .await
    .map_err(|_| "Compaction timed out.")??;
    if summary.trim().is_empty() {
        return Ok(json!({"notice": "The model returned no summary."}));
    }

    let _write = st.chat_lock.lock().await;
    let chat = work_chat(st, &id, &Value::Null).await?;
    let mut messages = transcript(&chat);
    if messages != original {
        return Ok(json!({"notice": "Session changed during compaction — try again."}));
    }
    // Keep older summaries identifiable. History starts at the latest one.
    let mut summary_msg =
        json!({"role": "assistant", "content": summary.trim(), "model": model, "summary": true});
    persist::stamp_message(&mut summary_msg, turns::now_ms());
    messages.push(summary_msg);
    let db = st.db.as_ref().ok_or("no server db")?;
    server_store::write_messages(db, &id, &messages, None).await?;
    st.redo_history.clear(&id);
    result(st, &id, None).await
}

pub(super) async fn change_turn(
    st: &BridgeState,
    args: &Value,
    redo: bool,
) -> Result<Value, String> {
    let id = super::arg_str(args, "id")?;
    let _write = st.chat_lock.lock().await;
    let chat = work_chat(st, &id, args).await?;
    let revision = chat["rev"].as_i64().unwrap_or_default();
    let mut messages = transcript(&chat);
    let (removed, context_only) = if redo {
        let history = st.redo_history.0.lock().unwrap();
        let Some(turn) = history
            .get(&id)
            .filter(|s| s.revision == revision)
            .and_then(|s| s.turns.last())
        else {
            return Ok(
                json!({"notice": "Transcript changed since the undo — redo is no longer possible."}),
            );
        };
        messages.splice(turn.index..turn.index, turn.messages.clone());
        (None, turn.messages.first().is_some_and(|msg| msg["contextCleared"] == true))
    } else if messages.last().is_some_and(|msg| msg["contextCleared"] == true) {
        let index = messages.len() - 1;
        let marker = messages.pop().unwrap();
        (Some(RemovedTurn { index, messages: vec![marker] }), true)
    } else {
        let Some(index) = messages.iter().rposition(|msg| msg["role"] == "user") else {
            return Ok(json!({"notice": "Nothing to undo — no user message yet."}));
        };
        if messages
            .get(index + 1)
            .is_none_or(|msg| !persist::is_assistant_reply(msg))
        {
            return Ok(json!({"notice": "Nothing to undo — last user message has no reply yet."}));
        }
        let mut gone: Vec<Value> = messages.drain(index..index + 2).collect();
        // redo is the only copy left once the rows are gone: keep the
        // pictures themselves, a reference could not be resolved any more
        let db = st.db.as_ref().ok_or("no server db")?;
        server_store::hydrate_images(db, &id, &mut gone).await?;
        (Some(RemovedTurn { index, messages: gone }), false)
    };
    let db = st.db.as_ref().ok_or("no server db")?;
    let (notice, moved_files) = if context_only {
        let notice = if redo { "Cleared context." } else { "Restored context." };
        (notice.to_owned(), false)
    } else {
        match apply_files(st, &id, redo).await {
            Ok(msg) => (msg, true),
            Err(err)
                if err.starts_with(if redo {
                    "Nothing to redo"
                } else {
                    "Nothing to undo"
                }) =>
            {
                let msg = if redo {
                    "Redone last turn — no file changes to replay."
                } else {
                    "Undone last turn — no file changes to revert."
                };
                (msg.to_owned(), false)
            }
            Err(err) => {
                return Err(format!(
                    "{} failed: {err}",
                    if redo { "Redo" } else { "Undo" }
                ));
            }
        }
    };
    let next_revision =
        match server_store::write_messages(db, &id, &messages, Some(turns::now_ms())).await {
            Ok(revision) => revision,
            Err(err) => {
                if moved_files {
                    apply_files(st, &id, !redo).await.map_err(|rollback| {
                        format!("{err}; restoring the file changes failed: {rollback}")
                    })?;
                }
                return Err(err);
            }
        };

    {
        let mut history = st.redo_history.0.lock().unwrap();
        let stack = history.entry(id.clone()).or_default();
        if stack.revision != revision {
            stack.turns.clear();
        }
        if let Some(turn) = removed {
            if stack.turns.len() == 20 {
                stack.turns.remove(0);
            }
            stack.turns.push(turn);
        } else {
            stack.turns.pop();
        }
        stack.revision = next_revision;
    }
    result(st, &id, Some(notice)).await
}

async fn apply_files(st: &BridgeState, id: &str, redo: bool) -> Result<String, String> {
    if redo {
        crate::work_redo_logic(&st.undo, id.to_owned()).await
    } else {
        crate::work_undo_logic(&st.undo, id.to_owned()).await
    }
}

async fn result(st: &BridgeState, id: &str, notice: Option<String>) -> Result<Value, String> {
    let mut chat = actions::load(st, id).await?;
    st.redo_history.decorate(&mut chat);
    Ok(json!({"chat": chat, "notice": notice}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn undo_then_redo_keeps_the_pictures() {
        let db = sqlx::SqlitePool::connect("sqlite::memory:").await.unwrap();
        server_store::init_schema(&db).await.unwrap();
        let png = "data:image/png;base64,AAAA";
        let chat = json!({"id": "pics", "title": "P", "createdAt": 1, "mode": "work", "messages": [
            {"role": "user", "content": "look", "images": [png]},
            {"role": "assistant", "content": "nice", "model": "m"},
        ]});
        server_store::merge_json(&db, &json!([chat]), vec![], &Default::default()).await.unwrap();
        let st = Arc::new(BridgeState { db: Some(db.clone()), ..Default::default() });
        let args = json!({"id": "pics"});
        let cleared = clear_context(&st, &args).await.unwrap();
        assert!(cleared.to_string().contains("vicuna-img:") && !cleared.to_string().contains("base64"));
        change_turn(&st, &args, false).await.unwrap(); // the clear marker
        change_turn(&st, &args, false).await.unwrap(); // the photo turn
        assert_eq!(transcript(&server_store::load_chat(&db, "pics").await.unwrap().unwrap()).len(), 0);
        change_turn(&st, &args, true).await.unwrap();
        let back = server_store::load_chat(&db, "pics").await.unwrap().unwrap();
        assert_eq!(back["messages"][0]["images"], json!([png]));
    }

    #[tokio::test]
    async fn undo_across_clear_preserves_file_history() {
        let db = sqlx::SqlitePool::connect("sqlite::memory:").await.unwrap();
        server_store::init_schema(&db).await.unwrap();
        let dir = std::env::temp_dir().join(format!("vicuna-clear-{}", turns::uuid()));
        std::fs::create_dir(&dir).unwrap();
        let workspace = dir.to_str().unwrap();
        let path = dir.join("file.txt");
        let before = vec![json!({"role": "user", "content": "old"}), json!({"role": "assistant", "content": "old reply"})];
        server_store::create_chat(&db, &json!({
            "id": "work", "title": "Work", "createdAt": 1, "mode": "work",
            "workspace": workspace, "messages": before
        })).await.unwrap();
        let before = transcript(&server_store::load_chat(&db, "work").await.unwrap().unwrap());
        let st = Arc::new(BridgeState { db: Some(db.clone()), ..Default::default() });
        let args = json!({"id": "work"});
        crate::undo_begin_turn(&st.undo, "work", workspace);
        crate::undo_record_write(&st.undo, "work", "file.txt", false, vec![], b"before clear");
        std::fs::write(&path, "before clear").unwrap();

        let cleared = clear_context(&st, &args).await.unwrap();
        let cleared_messages = transcript(&cleared["chat"]);
        assert_eq!(cleared_messages.len(), 3);
        assert_eq!(cleared_messages[2]["contextCleared"], true);
        let repeated = clear_context(&st, &args).await.unwrap();
        assert_eq!(repeated["notice"], "There is no context to clear.");

        let undone = change_turn(&st, &args, false).await.unwrap();
        assert_eq!(transcript(&undone["chat"]), before);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "before clear");
        let redone = change_turn(&st, &args, true).await.unwrap();
        assert_eq!(transcript(&redone["chat"]), cleared_messages);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "before clear");

        let mut next = cleared_messages.clone();
        next.extend([json!({"role": "user", "content": "new"}), json!({"role": "assistant", "content": "new reply"})]);
        server_store::write_messages(&db, "work", &next, None).await.unwrap();
        crate::undo_begin_turn(&st.undo, "work", workspace);
        crate::undo_record_write(&st.undo, "work", "file.txt", true, b"before clear".to_vec(), b"after clear");
        std::fs::write(&path, "after clear").unwrap();
        let undone = change_turn(&st, &args, false).await.unwrap();
        assert_eq!(transcript(&undone["chat"]), cleared_messages);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "before clear");
        std::fs::remove_dir_all(dir).unwrap();
    }
}
