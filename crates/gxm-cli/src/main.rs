fn main() -> std::process::ExitCode {
    gxm_cli::run(&gxm_cli::process_env(&[]), &std::env::args().skip(1).collect::<Vec<_>>())
}
