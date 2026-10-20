#[cfg(target_os = "linux")]
#[tokio::main]
async fn main() {
    use hearth_guest_session::*;
    let args: Vec<_> = std::env::args().collect();
    let result = match args.get(1).map(String::as_str) {
        Some("bootstrap") => bootstrap().await,
        Some("relay") if args.len() == 4 && args[2] == "--socket" => {
            relay(std::path::Path::new(&args[3])).await
        }
        Some("gateway-relay") if args.len() == 6 && args[2] == "--socket" && args[4] == "--uid" => {
            match args[5].parse::<u32>() {
                Ok(uid) => gateway_relay(std::path::Path::new(&args[3]), uid).await,
                Err(_) => Err(LaunchError::Invalid("gateway relay UID")),
            }
        }
        Some("serve") if args.len() == 6 && args[2] == "--config" && args[4] == "--receipt-key" => {
            match RootService::open_authenticated(
                std::path::Path::new(&args[3]),
                std::path::Path::new(&args[5]),
            )
            .await
            {
                Ok(service) => service.serve().await,
                Err(e) => Err(e),
            }
        }
        Some("serve") if args.len() == 4 && args[2] == "--config" => {
            match RootService::open(std::path::Path::new(&args[3])).await {
                Ok(service) => service.serve().await,
                Err(e) => Err(e),
            }
        }
        _ => Err(LaunchError::Invalid(
            "usage: hearth-guest-launcher serve --config FILE [--receipt-key FILE] | bootstrap | gateway-relay --socket PATH --uid UID",
        )),
    };
    if let Err(error) = result {
        eprintln!("hearth guest launcher: {error}");
        std::process::exit(1);
    }
}
#[cfg(not(target_os = "linux"))]
fn main() {
    eprintln!("Linux PID1 launcher required");
    std::process::exit(1);
}
