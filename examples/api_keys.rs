//! List the API keys this credential can see.
//!
//!     EVENTIUM_API_KEY=evk_... cargo run --example api_keys
//!
//! Note what this does NOT do: it never reads the response's `keys`
//! property by name. `GET /api/api-keys` returns its collection under
//! `keys`, while others use `items`, `data`, `endpoints` and more -- so a
//! caller that hardcodes one is correct for one endpoint and silently empty
//! for the rest. Reaching past `ApiKeys::list` is how SDK-DEFECT-01
//! happened.

use eventium::Client;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let client = Client::from_env()?;

    // Whether a credential is CONFIGURED, not whether it is accepted.
    // Failing here gives a usable message instead of a 401 to decode.
    if !client.is_authenticated() {
        eprintln!("No credential. Set EVENTIUM_API_KEY or EVENTIUM_BEARER_TOKEN.");
        std::process::exit(2);
    }

    let keys = client.api_keys().list().await?;
    println!(
        "{} key{}",
        keys.len(),
        if keys.len() == 1 { "" } else { "s" }
    );
    for key in &keys {
        // The secret is returned once, at creation, and never again --
        // so there is nothing here to redact.
        println!(
            "  {:<28} {:<24} {}",
            key["id"].as_str().unwrap_or("(no id)"),
            key["name"].as_str().unwrap_or("(unnamed)"),
            key["created_at"].as_str().unwrap_or("")
        );
    }
    Ok(())
}
