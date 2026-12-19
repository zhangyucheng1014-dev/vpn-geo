use std::{
    io::{Read, Write},
    path::PathBuf,
    process::{Command, ExitCode},
};

use clap::{Args, Parser, Subcommand};
use log::error;
use vpn_geo_app::{
    AppError, ScanOptions,
    ports::SystemApplyRequest,
    services::{self, App},
};
use vpn_geo_domain::{
    VERSION,
    config::Config,
    model::{ApplyReport, Ecosystem, MirrorCandidate, ScanReport},
};
use vpn_geo_infra::{
    Ports,
    ports_impl::{
        SystemLayout, config_repository::load_config, handle_system_apply_request, run_helper,
    },
};

#[derive(Debug, Parser)]
#[command(name = "vpn-geo", version = VERSION, about = "Proxy-aware cross-distro mirror accelerator")]
struct Cli {
    #[arg(short = 'c', long, global = true, value_name = "PATH")]
    config: Option<PathBuf>,
    #[arg(short = 'v', long, global = true)]
    verbose: bool,
    #[command(subcommand)]
    command: Option<Commands>,
}

#[derive(Debug, Subcommand)]
enum Commands {
    /// Run the background proxy and egress watcher
    Daemon,
    /// Show the active proxy, egress country, and managed package managers
    Status(StatusArgs),
    /// Detect, benchmark, and apply configuration immediately
    Scan(ScanArgs),
    /// List or refresh official and custom mirror catalogs
    Mirrors(MirrorsArgs),
    /// Check proxy discovery, egress, managers, and the privileged helper
    Doctor(JsonArgs),
    /// Show recent systemd journal entries
    Logs(LogsArgs),
    /// Restore files backed up before vpn-geo took them over
    Restore(RestoreArgs),
    /// Internal root helper service entry point
    Helper,
    /// Internal root apply entry point used by sudo fallback
    SystemApply,
}

#[derive(Debug, Args)]
struct StatusArgs {
    #[arg(long)]
    json: bool,
    #[arg(long)]
    direct: bool,
}

#[derive(Debug, Args)]
struct ScanArgs {
    #[arg(long)]
    json: bool,
    #[arg(long)]
    direct: bool,
}

#[derive(Debug, Args)]
struct JsonArgs {
    #[arg(long)]
    json: bool,
}

#[derive(Debug, Args)]
struct LogsArgs {
    #[arg(short = 'n', long, default_value_t = 100)]
    lines: usize,
}

#[derive(Debug, Args)]
struct RestoreArgs {
    #[arg(long)]
    yes: bool,
}

#[derive(Debug, Args)]
struct MirrorsArgs {
    #[command(subcommand)]
    action: MirrorAction,
}

#[derive(Debug, Subcommand)]
enum MirrorAction {
    /// Show built-in, cached, and custom mirrors
    List(MirrorListArgs),
    /// Refresh dynamic official mirror catalogs
    Refresh(MirrorRefreshArgs),
}

#[derive(Debug, Args)]
struct MirrorListArgs {
    #[arg(long, value_parser = parse_ecosystem)]
    ecosystem: Option<Ecosystem>,
    #[arg(long)]
    json: bool,
}

#[derive(Debug, Args)]
struct MirrorRefreshArgs {
    #[arg(long, value_parser = parse_ecosystem)]
    ecosystem: Option<Ecosystem>,
    #[arg(long)]
    direct: bool,
    #[arg(long)]
    json: bool,
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    let cli = Cli::parse();
    init_logging(cli.verbose);
    let layout = SystemLayout::real();
    let command = cli.command.unwrap_or(Commands::Status(StatusArgs {
        json: false,
        direct: false,
    }));

    match &command {
        Commands::Helper => return finish(run_helper(layout).await.map(|_| 0)),
        Commands::SystemApply => return system_apply(&layout),
        Commands::Logs(args) => return logs(&layout, args.lines),
        _ => {}
    }

    let (config, config_path) = match load_config(&layout, cli.config.as_deref()).await {
        Ok(value) => value,
        Err(_) if matches!(&command, Commands::Restore(_)) => (
            Config::default(),
            layout.home_path(".config/vpn-geo/config.toml"),
        ),
        Err(error) => return finish(Err(error)),
    };
    let ports = Ports::real();
    let app = App::new(config, config_path, ports);
    let result = match command {
        Commands::Daemon => services::daemon(&app).await.map(|_| 0),
        Commands::Status(args) => status(&app, args).await,
        Commands::Scan(args) => scan(&app, args).await,
        Commands::Mirrors(args) => mirrors(&app, args).await,
        Commands::Doctor(args) => doctor(&app, args).await,
        Commands::Restore(args) => restore(&app, args).await,
        Commands::Helper | Commands::SystemApply | Commands::Logs(_) => unreachable!(),
    };
    finish(result)
}

fn finish(result: Result<u8, AppError>) -> ExitCode {
    match result {
        Ok(code) => ExitCode::from(code),
        Err(error) => {
            error!("{error}");
            ExitCode::from(error.exit_code())
        }
    }
}

fn init_logging(verbose: bool) {
    let _ = log::set_logger(&Logger);
    log::set_max_level(if verbose {
        log::LevelFilter::Debug
    } else {
        log::LevelFilter::Info
    });
}

struct Logger;

impl log::Log for Logger {
    fn enabled(&self, metadata: &log::Metadata<'_>) -> bool {
        metadata.level() <= log::max_level()
    }

    fn log(&self, record: &log::Record<'_>) {
        if self.enabled(record.metadata()) {
            let _ = writeln!(std::io::stderr(), "{} {}", record.level(), record.args());
        }
    }

    fn flush(&self) {}
}

fn parse_ecosystem(value: &str) -> Result<Ecosystem, String> {
    Ecosystem::parse(value).ok_or_else(|| {
        format!(
            "unknown ecosystem {value:?}; expected one of {}",
            Ecosystem::ALL
                .iter()
                .map(|ecosystem| ecosystem.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        )
    })
}

async fn status(app: &App<Ports>, args: StatusArgs) -> Result<u8, AppError> {
    let (proxy, probe, managers, last_report) = services::probe_status(app, args.direct).await?;
    if args.json {
        print_json(&serde_json::json!({
            "proxy": proxy,
            "egress": probe,
            "managers": managers,
            "last_report": last_report,
        }))?;
    } else {
        println!(
            "Proxy:          {}",
            if proxy.active {
                format!(
                    "active ({}, {})",
                    proxy
                        .source
                        .map(|source| source.as_str())
                        .unwrap_or("unknown"),
                    proxy.endpoint.as_deref().unwrap_or("unknown")
                )
            } else {
                "inactive (direct)".to_owned()
            }
        );
        println!("Exit country:   {}", probe.location.country_code);
        println!(
            "Egress IP hash: {}",
            probe.location.ip_hash.as_deref().unwrap_or("-")
        );
        println!("Egress latency: {:.1} ms", probe.latency_ms);
        println!("Managers:");
        for manager in &managers {
            if manager.installed {
                println!(
                    "  {:<8} {}  mirror={}  proxy={}",
                    manager.manager.as_str(),
                    if manager.managed {
                        "managed"
                    } else {
                        "installed"
                    },
                    manager.current_mirror.as_deref().unwrap_or("-"),
                    if manager.proxy_configured {
                        "configured"
                    } else {
                        "direct"
                    }
                );
            }
        }
        if let Some(report) = last_report {
            println!("Last scan:      {}", report.generated_at);
            print_scan_selections(&report);
            print_warnings(&report);
        }
    }
    Ok(0)
}

async fn scan(app: &App<Ports>, args: ScanArgs) -> Result<u8, AppError> {
    let report = services::scan(
        app,
        ScanOptions {
            direct: args.direct,
            refresh: true,
        },
    )
    .await?;
    if args.json {
        print_json(&report)?;
    } else {
        print_scan_report(&report);
    }
    Ok(0)
}

async fn mirrors(app: &App<Ports>, args: MirrorsArgs) -> Result<u8, AppError> {
    match args.action {
        MirrorAction::List(args) => {
            let mirrors = services::list_mirrors(app, args.ecosystem, false, false).await?;
            print_mirrors(&mirrors, args.json)?;
        }
        MirrorAction::Refresh(args) => {
            let mirrors = services::list_mirrors(app, args.ecosystem, true, args.direct).await?;
            print_mirrors(&mirrors, args.json)?;
        }
    }
    Ok(0)
}

async fn doctor(app: &App<Ports>, args: JsonArgs) -> Result<u8, AppError> {
    let report = services::doctor(app).await;
    if args.json {
        print_json(&report)?;
    } else {
        for check in &report.checks {
            println!(
                "  {:<18} {}  {}",
                check.name,
                if check.ok { "OK" } else { "WARN" },
                check.detail
            );
        }
    }
    Ok(if report.checks.iter().all(|check| check.ok) {
        0
    } else {
        1
    })
}

async fn restore(app: &App<Ports>, args: RestoreArgs) -> Result<u8, AppError> {
    if !args.yes {
        return Err(AppError::Domain(vpn_geo_domain::DomainError::invalid(
            "restore changes managed system and user files; confirm with --yes",
        )));
    }
    let reports = services::restore(app).await?;
    print_reports(&reports);
    Ok(0)
}

fn system_apply(layout: &SystemLayout) -> ExitCode {
    let mut payload = Vec::new();
    if let Err(error) = std::io::stdin()
        .take(4 * 1024 * 1024)
        .read_to_end(&mut payload)
    {
        eprintln!("read system-apply request: {error}");
        return ExitCode::from(1);
    }
    let response = match serde_json::from_slice::<SystemApplyRequest>(&payload) {
        Ok(request) => {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build();
            match runtime {
                Ok(runtime) => runtime.block_on(handle_system_apply_request(layout, request)),
                Err(error) => vpn_geo_app::ports::SystemApplyResponse {
                    ok: false,
                    reports: Vec::new(),
                    message: Some(format!("create runtime: {error}")),
                },
            }
        }
        Err(error) => vpn_geo_app::ports::SystemApplyResponse {
            ok: false,
            reports: Vec::new(),
            message: Some(format!("invalid request: {error}")),
        },
    };
    match serde_json::to_string(&response) {
        Ok(json) => println!("{json}"),
        Err(error) => eprintln!("encode response: {error}"),
    }
    ExitCode::from(if response.ok { 0 } else { 1 })
}

fn logs(layout: &SystemLayout, lines: usize) -> ExitCode {
    let lines = lines.clamp(1, 5000).to_string();
    let line_arg = lines.as_str();
    for args in [
        vec![
            "--user",
            "-u",
            "vpn-geo.service",
            "-n",
            line_arg,
            "--no-pager",
        ],
        vec!["-u", "vpn-geo-helper.service", "-n", line_arg, "--no-pager"],
    ] {
        if let Ok(output) = Command::new("journalctl").args(&args).output() {
            if output.status.success() && !output.stdout.is_empty() {
                print!("{}", String::from_utf8_lossy(&output.stdout));
                return ExitCode::SUCCESS;
            }
        }
    }
    eprintln!(
        "journalctl unavailable; state is stored in {}",
        layout.state_dir().join("state.json").display()
    );
    ExitCode::from(1)
}

fn print_json<T: serde::Serialize>(value: &T) -> Result<(), AppError> {
    println!(
        "{}",
        serde_json::to_string_pretty(value)
            .map_err(|error| AppError::Internal(format!("encode JSON: {error}")))?
    );
    Ok(())
}

fn print_scan_report(report: &ScanReport) {
    println!(
        "Proxy:          {}",
        if report.proxy.active {
            format!(
                "active ({}, {})",
                report
                    .proxy
                    .source
                    .map(|source| source.as_str())
                    .unwrap_or("unknown"),
                report.proxy.endpoint.as_deref().unwrap_or("unknown")
            )
        } else {
            "inactive (direct)".to_owned()
        }
    );
    println!(
        "Exit country:   {}",
        report.exit_country.as_deref().unwrap_or("unknown")
    );
    println!("Egress latency: {:.1} ms", report.egress_latency_ms);
    print_scan_selections(report);
    print_reports(&report.applied);
    print_warnings(report);
}

fn print_scan_selections(report: &ScanReport) {
    if report.selections.is_empty() {
        return;
    }
    println!("Selected mirrors:");
    for selection in &report.selections {
        let Some(selected) = &selection.selected else {
            continue;
        };
        println!(
            "  {:<8} {:<14} {:>8.2} Mbps {:>8.1} ms  {}",
            selection.ecosystem.as_str(),
            selection.target.as_deref().unwrap_or("-"),
            selected.mbps,
            selected.latency_ms.unwrap_or_default(),
            selected.candidate.base_url
        );
    }
}

fn print_reports(reports: &[ApplyReport]) {
    if reports.is_empty() {
        return;
    }
    println!("Applied:");
    for report in reports {
        println!(
            "  {:<8} {}  {}",
            report.manager.as_str(),
            if report.changed {
                "changed"
            } else {
                "unchanged"
            },
            report.summary
        );
    }
}

fn print_warnings(report: &ScanReport) {
    if report.warnings.is_empty() {
        return;
    }
    println!("Warnings:");
    for warning in &report.warnings {
        println!("  - {warning}");
    }
}

fn print_mirrors(mirrors: &[MirrorCandidate], json: bool) -> Result<(), AppError> {
    if json {
        return print_json(&mirrors);
    }
    println!(
        "{:<8} {:<7} {:<18} {:<12} {:>8}  URL",
        "ECOSYSTEM", "COUNTRY", "NAME", "TARGET", "PRIORITY"
    );
    for mirror in mirrors {
        println!(
            "{:<8} {:<7} {:<18} {:<12} {:>8}  {}",
            mirror.ecosystem.as_str(),
            mirror.country_code,
            mirror.name,
            mirror.target.as_deref().unwrap_or("-"),
            mirror.priority,
            mirror.base_url
        );
    }
    Ok(())
}
