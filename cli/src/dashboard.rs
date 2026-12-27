//! Serves the live dashboard to browsers on this computer.

use std::io::Cursor;
use std::sync::{Arc, Mutex, PoisonError};

use anyhow::{Result, anyhow};
use pinger_core::live::{self, TargetState};
use pinger_core::recorder::Event;
use pinger_core::sample::Sample;
use pinger_core::target::Target;
use tiny_http::{Header, Method, Request, Response, Server};

/// "PING" on a phone keypad. Fixed, so that the address can be bookmarked.
const PORT: u16 = 7464;
const PAGE: &str = include_str!("dashboard.html");

pub struct Dashboard {
    pub url: String,
    states: Arc<Mutex<Vec<TargetState>>>,
}

impl Dashboard {
    /// Starts serving in the background, until the process exits.
    pub fn start(targets: &[Target]) -> Result<Self> {
        // Another pinger may be using the port. Never listens on the network, only on this computer.
        let server = Server::http(("127.0.0.1", PORT))
            .or_else(|_| Server::http(("127.0.0.1", 0)))
            .map_err(|e| anyhow!("{e}"))?;
        let port = server.server_addr().to_ip().map_or(PORT, |addr| addr.port());
        let states = Arc::new(Mutex::new(live::initial(targets)));
        let shared = states.clone();
        std::thread::Builder::new().name("dashboard".into()).spawn(move || {
            for request in server.incoming_requests() {
                let response = respond(&shared, &request, port);
                // The browser may be gone already.
                let _ = request.respond(response);
            }
        })?;
        Ok(Self { url: format!("http://127.0.0.1:{port}"), states })
    }

    pub fn update(&self, sample: &Sample, events: &[Event]) {
        live::update(&mut self.states.lock().unwrap_or_else(PoisonError::into_inner), sample, events);
    }
}

fn respond(states: &Mutex<Vec<TargetState>>, request: &Request, port: u16) -> Response<Cursor<Vec<u8>>> {
    // Other websites could point their own name at this computer to read the data.
    let host = request.headers().iter().find(|h| h.field.equiv("Host")).map(|h| h.value.as_str());
    if ![format!("127.0.0.1:{port}"), format!("localhost:{port}")].iter().any(|own| host == Some(own)) {
        return Response::from_string("unknown host").with_status_code(403);
    }
    if *request.method() != Method::Get {
        return Response::from_string("method not allowed").with_status_code(405);
    }
    let (content_type, body) = match request.url() {
        "/" => ("text/html; charset=utf-8", PAGE.to_owned()),
        "/targets" => {
            let states = states.lock().unwrap_or_else(PoisonError::into_inner).clone();
            ("application/json", serde_json::to_string(&states).expect("plain data"))
        }
        _ => return Response::from_string("not found").with_status_code(404),
    };
    Response::from_string(body)
        .with_header(format!("Content-Type: {content_type}").parse::<Header>().expect("valid header"))
        .with_header("Cache-Control: no-store".parse::<Header>().expect("valid header"))
}
