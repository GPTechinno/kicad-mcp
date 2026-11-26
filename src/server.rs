//! The MCP server: KiCad's API as tools.

use std::sync::Arc;

use rmcp::handler::server::router::tool::ToolRouter;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::{Implementation, ServerCapabilities, ServerConfig};
use rmcp::{ServerHandler, schemars, tool, tool_handler, tool_router};
use serde::Deserialize;
use serde_json::{Value as Json, json};

use crate::kicad::{Kicad, describe, with_document};

const INSTRUCTIONS: &str = "\
KiCad's IPC API (KiCad 10.0.8) on the running KiCad. Every command of the API is a protobuf \
message, sent here as JSON by its full name (kiapi.board.commands.GetItems, \
kiapi.common.commands.RunAction, ...); `describe` lists the messages of a package and the fields \
of a message, with the comments of KiCad's .proto files. Field names are those of the .proto \
files; enums by name; lengths and coordinates are integers in nanometres; KIIDs are \
{\"value\": \"<uuid>\"}. A command acts on a document: `document` (\"pcb\" or \"schematic\") puts \
the open one in the request (its `header`, `document` or `board`). The board commands need KiCad's PCB editor \
open; KiCad 10 has no schematic editing commands. Changes sent one by one each become an undo \
step in KiCad; `commit` sends several as one step, dropped whole if one fails.";

#[derive(Clone)]
pub struct Server {
    kicad: Arc<Kicad>,
    tool_router: ToolRouter<Self>,
}

#[derive(Deserialize, schemars::JsonSchema)]
pub struct RequestArgs {
    /// The full name of the request message, e.g. `kiapi.board.commands.GetItems`.
    #[serde(rename = "type")]
    kind: String,
    /// The message as JSON (field names of the .proto files); empty if omitted.
    #[serde(default)]
    body: Option<Json>,
    /// `pcb` or `schematic`: put that open document in the request's `header` or `document`.
    #[serde(default)]
    document: Option<String>,
}

#[derive(Deserialize, schemars::JsonSchema)]
pub struct Step {
    /// The full name of the request message.
    #[serde(rename = "type")]
    kind: String,
    /// The message as JSON; the commit's document is put in it.
    #[serde(default)]
    body: Option<Json>,
}

#[derive(Deserialize, schemars::JsonSchema)]
pub struct CommitArgs {
    /// `pcb` (or `schematic`): the document the commit changes.
    document: String,
    /// What the commit does, shown in KiCad's undo history.
    message: String,
    /// The requests, in order.
    steps: Vec<Step>,
}

#[derive(Deserialize, schemars::JsonSchema)]
pub struct DescribeArgs {
    /// A message or enum full name (`kiapi.board.types.Track`), or a prefix listing what it
    /// holds (`kiapi.board.commands`, `kiapi.common`).
    name: String,
}

fn pretty(value: &Json) -> String {
    serde_json::to_string_pretty(value).unwrap_or_else(|_| value.to_string())
}

#[tool_router]
impl Server {
    pub fn new(kicad: Kicad) -> Self {
        Self {
            kicad: Arc::new(kicad),
            tool_router: Self::tool_router(),
        }
    }

    /// KiCad's version and the documents open in its editors.
    #[tool]
    async fn status(&self) -> Result<String, String> {
        let (_, version) = self
            .kicad
            .call("kiapi.common.commands.GetVersion", &json!({}))
            .await
            .map_err(|e| format!("{e:#}"))?;
        let mut open = serde_json::Map::new();
        for kind in ["pcb", "schematic"] {
            let documents = match self
                .kicad
                .call(
                    "kiapi.common.commands.GetOpenDocuments",
                    &json!({ "type": if kind == "pcb" { "DOCTYPE_PCB" } else { "DOCTYPE_SCHEMATIC" } }),
                )
                .await
            {
                Ok((_, reply)) => reply.get("documents").cloned().unwrap_or(json!([])),
                Err(e) => json!(format!("{e:#}")),
            };
            open.insert(kind.into(), documents);
        }
        Ok(pretty(&json!({ "version": version, "open": open })))
    }

    /// Sends one request of KiCad's API and returns its reply as JSON, with the reply's type.
    #[tool]
    async fn request(&self, Parameters(args): Parameters<RequestArgs>) -> Result<String, String> {
        let mut body = args.body.unwrap_or(Json::Null);
        if let Some(kind) = &args.document {
            let document = self
                .kicad
                .document(kind)
                .await
                .map_err(|e| format!("{e:#}"))?;
            let (with, takes) =
                with_document(&args.kind, body, &document).map_err(|e| format!("{e:#}"))?;
            if !takes {
                return Err(format!("{} takes no document", args.kind));
            }
            body = with;
        } else if body.is_null() {
            body = json!({});
        }
        let (kind, reply) = self
            .kicad
            .call(&args.kind, &body)
            .await
            .map_err(|e| format!("{e:#}"))?;
        Ok(pretty(&json!({ "type": kind, "reply": reply })))
    }

    /// Sends several requests as one commit on a document: KiCad shows them once they all
    /// succeed, as one undo step; a failing one drops them all.
    #[tool]
    async fn commit(&self, Parameters(args): Parameters<CommitArgs>) -> Result<String, String> {
        let document = self
            .kicad
            .document(&args.document)
            .await
            .map_err(|e| format!("{e:#}"))?;
        let steps: Vec<(String, Json)> = args
            .steps
            .into_iter()
            .map(|s| (s.kind, s.body.unwrap_or(Json::Null)))
            .collect();
        let replies = self
            .kicad
            .commit(&document, &args.message, &steps)
            .await
            .map_err(|e| format!("{e:#}"))?;
        let replies: Vec<Json> = replies
            .into_iter()
            .map(|(kind, reply)| json!({ "type": kind, "reply": reply }))
            .collect();
        Ok(pretty(&json!(replies)))
    }

    /// Describes KiCad's API from its .proto files: a message's fields, an enum's values, or the
    /// messages and enums under a prefix.
    #[tool]
    async fn describe(&self, Parameters(args): Parameters<DescribeArgs>) -> Result<String, String> {
        Ok(describe(&args.name))
    }
}

#[tool_handler(router = self.tool_router)]
impl ServerHandler for Server {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new(
                env!("CARGO_PKG_NAME"),
                env!("CARGO_PKG_VERSION"),
            ))
            .with_instructions(INSTRUCTIONS)
    }
}
