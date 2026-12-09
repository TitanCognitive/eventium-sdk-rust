//! Stream one chat turn and print it as it arrives.
//!
//!     EVENTIUM_API_KEY=evk_... cargo run --example chat_stream -- "what can you do?"
//!
//! The thing worth copying is the end. `/api/chat/stream` sends its 200
//! before the first token exists, so a failure arrives INSIDE the stream and
//! a turn that was cut off looks exactly like one that finished. Checking
//! the status reports a failed turn as a success with no content.

use std::io::Write;

use eventium::Client;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let message = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "Hello.".to_string());
    let client = Client::from_env()?;
    if !client.is_authenticated() {
        eprintln!("No credential. Set EVENTIUM_API_KEY or EVENTIUM_BEARER_TOKEN.");
        std::process::exit(2);
    }

    // thread_id, workspace_id and last_event_id are all optional. Passing a
    // last_event_id RESUMES an interrupted turn instead of re-running it.
    let mut stream = client.chat().stream(&message, None, None, None).await?;

    while let Some(event) = stream.next_event().await? {
        let text = event.text();
        if !text.is_empty() {
            print!("{text}");
            std::io::stdout().flush()?;
        }
    }
    println!();

    // The stream ended without error, which is still not the same as the
    // turn having finished: a connection dropped between the last delta and
    // the terminal event ends the loop cleanly with a partial answer.
    if !stream.completed() {
        eprintln!(
            "warning: the stream ended without its terminal event; the answer \
             above is incomplete. Resume from last_event_id={}",
            stream.last_event_id()
        );
        std::process::exit(1);
    }
    if !stream.request_id().is_empty() {
        eprintln!("request_id={}", stream.request_id());
    }
    Ok(())
}
