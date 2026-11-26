//! KiCad's API: any of its messages, encoded from JSON and decoded to JSON by its descriptor, sent
//! in KiCad's envelope over NNG.

use std::fmt::Write as _;
use std::sync::LazyLock;
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use prost::Message as _;
use prost_reflect::{
    DescriptorPool, DeserializeOptions, DynamicMessage, Kind, MessageDescriptor, SerializeOptions,
};
use serde_json::{Value as Json, json};
use tokio::sync::Mutex;

use crate::nng::Req;

/// KiCad's API definitions, compiled from `proto/` by the build script.
pub static POOL: LazyLock<DescriptorPool> = LazyLock::new(|| {
    DescriptorPool::decode(&include_bytes!(concat!(env!("OUT_DIR"), "/kicad_api.bin"))[..])
        .expect("KiCad's API descriptors")
});

const TYPE_URL: &str = "type.googleapis.com/";
const DOCUMENT_SPECIFIER: &str = "kiapi.common.types.DocumentSpecifier";
const ITEM_HEADER: &str = "kiapi.common.types.ItemHeader";
/// How long KiCad gets to answer a request.
const TIMEOUT: Duration = Duration::from_secs(60);

// The envelope (`common/envelope.proto`), the messages every request and reply travel in.

#[derive(Clone, PartialEq, prost::Message)]
struct ApiRequestHeader {
    #[prost(string, tag = "1")]
    kicad_token: String,
    #[prost(string, tag = "2")]
    client_name: String,
}

#[derive(Clone, PartialEq, prost::Message)]
struct ApiRequest {
    #[prost(message, optional, tag = "1")]
    header: Option<ApiRequestHeader>,
    #[prost(message, optional, tag = "2")]
    message: Option<prost_types::Any>,
}

#[derive(Clone, PartialEq, prost::Message)]
struct ApiResponseHeader {
    #[prost(string, tag = "1")]
    kicad_token: String,
}

#[derive(Clone, PartialEq, prost::Message)]
struct ApiResponseStatus {
    #[prost(int32, tag = "1")]
    status: i32,
    #[prost(string, tag = "2")]
    error_message: String,
}

#[derive(Clone, PartialEq, prost::Message)]
struct ApiResponse {
    #[prost(message, optional, tag = "1")]
    header: Option<ApiResponseHeader>,
    #[prost(message, optional, tag = "2")]
    status: Option<ApiResponseStatus>,
    #[prost(message, optional, tag = "3")]
    message: Option<prost_types::Any>,
}

const AS_OK: i32 = 1;
const AS_TOKEN_MISMATCH: i32 = 6;

fn status_name(status: i32) -> String {
    POOL.get_enum_by_name("kiapi.common.ApiStatusCode")
        .and_then(|e| e.get_value(status))
        .map_or_else(|| status.to_string(), |v| v.name().to_string())
}

/// A message of the API by its full name.
pub fn message(name: &str) -> Result<MessageDescriptor> {
    POOL.get_message_by_name(name)
        .ok_or_else(|| anyhow!("no message {name} in KiCad's API (see `describe`)"))
}

/// A connection to a running KiCad, opened at the first request and again after a failure.
pub struct Kicad {
    address: String,
    client_name: String,
    state: Mutex<State>,
}

struct State {
    socket: Option<Req>,
    /// The token of the KiCad answering, sent back so that a request reaches the same instance.
    token: String,
}

impl Kicad {
    pub fn new(address: String, client_name: String, token: String) -> Self {
        Self {
            address,
            client_name,
            state: Mutex::new(State {
                socket: None,
                token,
            }),
        }
    }

    /// Sends `any` and returns the reply's message, its type name and bytes.
    async fn exchange(&self, any: prost_types::Any) -> Result<(String, Vec<u8>)> {
        let mut state = self.state.lock().await;
        let mut retried = false;
        loop {
            let fresh = state.socket.is_none();
            if fresh {
                state.socket = Some(Req::connect(&self.address).await?);
            }
            let request = ApiRequest {
                header: Some(ApiRequestHeader {
                    kicad_token: state.token.clone(),
                    client_name: self.client_name.clone(),
                }),
                message: Some(any.clone()),
            };
            let socket = state.socket.as_mut().expect("connected");
            let reply =
                match tokio::time::timeout(TIMEOUT, socket.request(&request.encode_to_vec())).await
                {
                    Ok(Ok(reply)) => reply,
                    failed => {
                        state.socket = None;
                        // a connection made before KiCad restarted fails at once: once more on a new
                        // one
                        if !fresh && !retried {
                            retried = true;
                            continue;
                        }
                        return Err(match failed {
                            Ok(Err(e)) => e,
                            _ => anyhow!("KiCad did not answer in {} s", TIMEOUT.as_secs()),
                        });
                    }
                };
            let response = ApiResponse::decode(&reply[..]).context("KiCad's reply")?;
            let status = response.status.unwrap_or_default();
            if status.status == AS_TOKEN_MISMATCH && !retried {
                // another KiCad answers the socket now
                state.token.clear();
                retried = true;
                continue;
            }
            if status.status != AS_OK {
                bail!(
                    "KiCad: {} ({})",
                    status.error_message,
                    status_name(status.status)
                );
            }
            if let Some(header) = response.header.filter(|h| !h.kicad_token.is_empty()) {
                state.token = header.kicad_token;
            }
            let message = response.message.unwrap_or_default();
            let kind = message.type_url.trim_start_matches(TYPE_URL).to_string();
            return Ok((kind, message.value));
        }
    }

    /// Sends the message `name` made from `body` (JSON, proto field names or JSON names) and
    /// returns the reply's type and its content as JSON.
    pub async fn call(&self, name: &str, body: &Json) -> Result<(String, Json)> {
        let descriptor = message(name)?;
        let request = DynamicMessage::deserialize_with_options(
            descriptor,
            body,
            &DeserializeOptions::new().deny_unknown_fields(true),
        )
        .with_context(|| format!("{name} from {body}"))?;
        let any = prost_types::Any {
            type_url: format!("{TYPE_URL}{name}"),
            value: request.encode_to_vec(),
        };
        let (kind, bytes) = self.exchange(any).await?;
        let content = decode(&kind, &bytes)?;
        Ok((kind, content))
    }

    /// The first open document of `kind` (`pcb`, `schematic`, or a `DocumentType` name).
    pub async fn document(&self, kind: &str) -> Result<Json> {
        let doctype = match kind {
            "pcb" | "board" => "DOCTYPE_PCB",
            "schematic" | "sch" => "DOCTYPE_SCHEMATIC",
            other => other,
        };
        let (_, open) = self
            .call(
                "kiapi.common.commands.GetOpenDocuments",
                &json!({ "type": doctype }),
            )
            .await
            .with_context(|| format!("no {kind} editor open in KiCad?"))?;
        open["documents"]
            .get(0)
            .cloned()
            .ok_or_else(|| anyhow!("no {kind} open in KiCad"))
    }

    /// Sends `steps` inside one commit on `document`, so that KiCad shows them as one change
    /// that one undo takes back. A failing step drops the commit and what came before it.
    pub async fn commit(
        &self,
        document: &Json,
        message: &str,
        steps: &[(String, Json)],
    ) -> Result<Vec<(String, Json)>> {
        let header = json!({ "document": document });
        let (_, begun) = self
            .call(
                "kiapi.common.commands.BeginCommit",
                &json!({ "header": header }),
            )
            .await?;
        let id = begun["id"].clone();
        let mut replies = Vec::new();
        for (i, (name, body)) in steps.iter().enumerate() {
            let result = match with_document(name, body.clone(), document) {
                Ok((body, _)) => self.call(name, &body).await,
                Err(e) => Err(e),
            };
            match result {
                Ok(reply) => replies.push(reply),
                Err(e) => {
                    let dropped = self
                        .call(
                            "kiapi.common.commands.EndCommit",
                            &json!({ "id": id, "action": "CMA_DROP", "header": header }),
                        )
                        .await;
                    let what = if dropped.is_ok() {
                        "the commit dropped"
                    } else {
                        "the commit could not be dropped"
                    };
                    return Err(e.context(format!("step {i} ({name}): {what}")));
                }
            }
        }
        self.call(
            "kiapi.common.commands.EndCommit",
            &json!({ "id": id, "action": "CMA_COMMIT", "message": message, "header": header }),
        )
        .await?;
        Ok(replies)
    }
}

/// Decodes the message `kind` to JSON, with the field names of the `.proto` files and 64-bit
/// integers as numbers (KiCad's coordinates are nanometres).
pub fn decode(kind: &str, bytes: &[u8]) -> Result<Json> {
    if kind.is_empty() {
        return Ok(Json::Null);
    }
    let message = DynamicMessage::decode(self::message(kind)?, bytes)
        .with_context(|| format!("decoding {kind}"))?;
    let options = SerializeOptions::new()
        .use_proto_field_name(true)
        .stringify_64_bit_integers(false)
        .skip_default_fields(true);
    message
        .serialize_with_options(serde_json::value::Serializer, &options)
        .with_context(|| format!("{kind} to JSON"))
}

/// Puts `document` in the request `name` made from `body`: in its `ItemHeader` (`header`) or
/// its `DocumentSpecifier` (`document`, `board`), unless `body` sets it already. Returns the body and
/// whether the message takes a document.
pub fn with_document(name: &str, body: Json, document: &Json) -> Result<(Json, bool)> {
    let descriptor = message(name)?;
    let mut body = match body {
        Json::Null => json!({}),
        Json::Object(_) => body,
        other => bail!("the body of {name} must be an object, not {other}"),
    };
    let object = body.as_object_mut().expect("an object");
    for field in descriptor.fields() {
        let Kind::Message(kind) = field.kind() else {
            continue;
        };
        // by type: board commands name it `board`, editor commands `document` or `header`
        match kind.full_name() {
            ITEM_HEADER => {
                let header = object.entry(field.name()).or_insert_with(|| json!({}));
                if let Some(header) = header.as_object_mut() {
                    header.entry("document").or_insert_with(|| document.clone());
                }
                return Ok((body, true));
            }
            DOCUMENT_SPECIFIER => {
                object
                    .entry(field.name())
                    .or_insert_with(|| document.clone());
                return Ok((body, true));
            }
            _ => {}
        }
    }
    Ok((body, false))
}

/// The comments on the element at `path` of the file of a descriptor.
fn comments(file: &prost_reflect::FileDescriptor, path: &[i32]) -> String {
    let Some(info) = &file.file_descriptor_proto().source_code_info else {
        return String::new();
    };
    info.location
        .iter()
        .find(|l| l.path == path)
        .and_then(|l| {
            l.leading_comments
                .as_deref()
                .or(l.trailing_comments.as_deref())
        })
        .map(|c| {
            c.lines()
                .map(|l| l.trim().trim_start_matches('*').trim())
                .filter(|l| !l.is_empty())
                .collect::<Vec<_>>()
                .join(" ")
        })
        .unwrap_or_default()
}

/// Describes `name`: a message (its fields, with their comments), an enum (its values), or every
/// message and enum whose full name starts with `name` (`kiapi.board.commands`, ...).
pub fn describe(name: &str) -> String {
    let mut out = String::new();
    if let Some(message) = POOL.get_message_by_name(name) {
        let file = message.parent_file();
        let _ = writeln!(out, "message {} ({})", message.full_name(), file.name());
        let about = comments(&file, message.path());
        if !about.is_empty() {
            let _ = writeln!(out, "  {about}");
        }
        for field in message.fields() {
            let kind = match field.kind() {
                Kind::Message(m) => m.full_name().to_string(),
                Kind::Enum(e) => format!(
                    "{} ({})",
                    e.full_name(),
                    e.values()
                        .map(|v| v.name().to_string())
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
                other => format!("{other:?}").to_lowercase(),
            };
            let repeated = if field.is_list() { "repeated " } else { "" };
            let oneof = field
                .containing_oneof()
                .map(|o| format!(" [oneof {}]", o.name()))
                .unwrap_or_default();
            let _ = write!(
                out,
                "  {} = {}: {repeated}{kind}{oneof}",
                field.name(),
                field.number()
            );
            let about = comments(&file, field.path());
            if !about.is_empty() {
                let _ = write!(out, " // {about}");
            }
            out.push('\n');
        }
        return out;
    }
    if let Some(e) = POOL.get_enum_by_name(name) {
        let file = e.parent_file();
        let _ = writeln!(out, "enum {} ({})", e.full_name(), file.name());
        for value in e.values() {
            let _ = write!(out, "  {} = {}", value.name(), value.number());
            let about = comments(&file, value.path());
            if !about.is_empty() {
                let _ = write!(out, " // {about}");
            }
            out.push('\n');
        }
        return out;
    }
    let mut found = false;
    for message in POOL
        .all_messages()
        .filter(|m| m.full_name().starts_with(name))
    {
        found = true;
        let about = comments(&message.parent_file(), message.path());
        let about: String = about.chars().take(140).collect();
        let _ = writeln!(out, "message {}  {about}", message.full_name());
    }
    for e in POOL.all_enums().filter(|e| e.full_name().starts_with(name)) {
        found = true;
        let _ = writeln!(out, "enum {}", e.full_name());
    }
    if !found {
        let _ = writeln!(
            out,
            "nothing named {name:?}; packages: kiapi.common.commands, kiapi.common.types, \
             kiapi.board.commands, kiapi.board.types, kiapi.board, kiapi.schematic.types"
        );
    }
    out
}
