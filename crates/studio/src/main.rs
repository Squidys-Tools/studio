fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("raster") => studio::raster::run(&args[1..]),
        Some("copy") => studio::copy::run(&args[1..]),
        Some("twin") => studio::twin::run(&args[1..]),
        Some("film") => std::process::exit(film::cli::run(&args[1..])),
        Some("render") => studio::render::run(&args[1..]),
        Some("sound") => std::process::exit(sound::cli::run(&args[1..])),
        _ => {
            eprintln!("usage: studio <raster|copy|twin|film|render|sound> ...");
            std::process::exit(2);
        }
    }
}
