//! Is the gateway reachable, and what does this build implement?
//!
//!     cargo run --example health
//!
//! The smallest complete program: `/api/health` needs no credential, so this
//! runs against a stock install with nothing configured. Set
//! `EVENTIUM_BASE_URL` to point somewhere other than the public gateway.

use eventium::{resources::Health, Client};

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let client = Client::from_env()?;
    println!(
        "eventium {} , contract {}",
        eventium::VERSION,
        client.contract_version()
    );
    println!("gateway: {}", client.base_url());

    let health = client.health().check().await?;

    // Not "the call returned Ok". A 200 says the gateway answered, not that
    // it is well; the body says that, and it has used two shapes across
    // releases -- which is why this is a function and not a field read.
    if Health::is_ok(&health) {
        println!("health: ok");
        Ok(())
    } else {
        println!("health: NOT ok\n{health:#}");
        std::process::exit(1);
    }
}
