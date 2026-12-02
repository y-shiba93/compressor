mod server;

use clap::{Args, Parser, Subcommand};
use image_compressor::{optimize_image, OptimizeOptions};
use std::path::PathBuf;

#[derive(Parser)]
#[command(name = "image-compressor", version, about = "画像圧縮とローカルWeb UI", args_conflicts_with_subcommands = true)]
struct Cli {
    #[command(subcommand)]
    command: Option<Command>,
    /// 入力画像 (jpg, jpeg, png, webp, gif, svg)
    input: Option<PathBuf>,
    #[arg(short, long)]
    output: Option<PathBuf>,
    #[arg(long, default_value = "350", value_parser = positive_kib)]
    target_kib: f64,
    #[arg(long, default_value_t = 1600, value_parser = clap::value_parser!(u32).range(1..))]
    max_width: u32,
}

#[derive(Subcommand)]
enum Command {
    /// ブラウザー用UIを起動する
    Serve(Serve),
}

#[derive(Args)]
struct Serve {
    #[arg(long)]
    host: Option<String>,
    #[arg(long)]
    port: Option<u16>,
}

fn positive_kib(value: &str) -> Result<f64, String> {
    let value: f64 = value.parse().map_err(|_| "target-kibは正の数で指定してください")?;
    if !value.is_finite() || value * 1024.0 < 1.0 || value * 1024.0 >= usize::MAX as f64 {
        return Err("target-kibは1バイト以上の有限の正数で指定してください".into());
    }
    Ok(value)
}

#[tokio::main]
async fn main() {
    if let Err(error) = run().await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}

async fn run() -> Result<(), Box<dyn std::error::Error>> {
    let cli = Cli::parse();
    if let Some(Command::Serve(args)) = cli.command {
        let host = args.host.or_else(|| std::env::var("HOST").ok().filter(|s| !s.is_empty())).unwrap_or_else(|| "127.0.0.1".into());
        let port = match args.port {
            Some(port) => port,
            None => std::env::var("PORT").ok().filter(|s| !s.is_empty()).map(|s| s.parse::<u16>()).transpose()?.unwrap_or(4173),
        };
        server::serve(&host, port).await?;
        return Ok(());
    }
    let Some(input) = cli.input else {
        use clap::CommandFactory;
        Cli::command().print_help()?;
        println!();
        return Ok(());
    };
    let cwd = std::env::current_dir()?;
    let input = if input.is_absolute() { input } else { cwd.join(input) };
    let filename = input.file_name().and_then(|s| s.to_str()).ok_or("有効な入力ファイル名を指定してください")?;
    let options = OptimizeOptions {
        target_bytes: (cli.target_kib * 1024.0) as usize,
        max_width: cli.max_width,
        min_width: cli.max_width.min(OptimizeOptions::default().min_width),
        ..Default::default()
    };
    let result = optimize_image(&std::fs::read(&input)?, filename, &options)?;
    let output = cli.output.unwrap_or_else(|| {
        let filename = std::path::Path::new(&result.filename);
        let stem = filename.file_stem().unwrap_or_default().to_string_lossy();
        let extension = filename.extension().map(|s| format!(".{}", s.to_string_lossy())).unwrap_or_default();
        input.with_file_name(format!("{stem}.compressed{extension}"))
    });
    let output = if output.is_absolute() { output } else { cwd.join(output) };
    if let Some(parent) = output.parent() { std::fs::create_dir_all(parent)?; }
    std::fs::write(&output, &result.buffer)?;
    println!("{}", serde_json::json!({
        "input": input, "output": output,
        "originalBytes": result.original_bytes, "outputBytes": result.output_bytes,
        "optimized": result.optimized, "format": result.format, "width": result.width,
        "quality": result.quality, "targetReached": result.target_reached,
    }));
    Ok(())
}
