//! An MCP server for KiCad's IPC API, and a command line for it: every command of KiCad 10's API,
//! encoded from JSON by the API's own definitions, over NNG to the running KiCad.

mod kicad;
mod nng;
mod server;

use std::process::ExitCode;

use clap::{Parser, Subcommand};
use rmcp::ServiceExt;
use serde_json::Value as Json;

use kicad::Kicad;

#[derive(Parser)]
#[command(version, about)]
struct Args {
    /// KiCad's API socket [default: $KICAD_API_SOCKET, or KiCad's ipc:///tmp/kicad/api.sock]
    #[arg(long, global = true)]
    socket: Option<String>,
    /// The token of the KiCad to talk to [default: $KICAD_API_TOKEN, or the first to answer]
    #[arg(long, global = true)]
    token: Option<String>,
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    /// Serve MCP on stdin and stdout (what runs without a command)
    Serve,
    /// KiCad's version and its open documents
    Status,
    /// Send one request and print its reply
    Call {
        /// The request's full name, e.g. kiapi.board.commands.GetItems
        name: String,
        /// The request as JSON
        #[arg(default_value = "{}")]
        body: String,
        /// Put the open `pcb` or `schematic` in the request
        #[arg(long)]
        document: Option<String>,
    },
    /// Describe a message, an enum, or what a prefix holds
    Describe { name: String },
}

fn kicad(args: &Args) -> Kicad {
    let socket = args
        .socket
        .clone()
        .or_else(|| std::env::var("KICAD_API_SOCKET").ok())
        .unwrap_or_else(|| "ipc:///tmp/kicad/api.sock".into());
    let token = args
        .token
        .clone()
        .or_else(|| std::env::var("KICAD_API_TOKEN").ok())
        .unwrap_or_default();
    Kicad::new(socket, "kicad-mcp".into(), token)
}

async fn run(args: Args) -> anyhow::Result<()> {
    let kicad = kicad(&args);
    match args.command.unwrap_or(Command::Serve) {
        Command::Serve => {
            let service = server::Server::new(kicad)
                .serve(rmcp::transport::stdio())
                .await?;
            service.waiting().await?;
        }
        Command::Status => {
            let (_, version) = kicad
                .call("kiapi.common.commands.GetVersion", &serde_json::json!({}))
                .await?;
            println!("{version}");
            for kind in ["pcb", "schematic"] {
                match kicad.document(kind).await {
                    Ok(document) => println!("{kind}: {document}"),
                    Err(e) => println!("{kind}: {e:#}"),
                }
            }
        }
        Command::Call {
            name,
            body,
            document,
        } => {
            let mut body: Json = serde_json::from_str(&body)?;
            if let Some(kind) = document {
                let document = kicad.document(&kind).await?;
                let (with, takes) = kicad::with_document(&name, body, &document)?;
                anyhow::ensure!(takes, "{name} takes no document");
                body = with;
            }
            let (kind, reply) = kicad.call(&name, &body).await?;
            println!("{kind}");
            println!("{}", serde_json::to_string_pretty(&reply)?);
        }
        Command::Describe { name } => print!("{}", kicad::describe(&name)),
    }
    Ok(())
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    match run(Args::parse()).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("kicad-mcp: {e:#}");
            ExitCode::FAILURE
        }
    }
}
