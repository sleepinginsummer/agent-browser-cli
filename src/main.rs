mod cli;
mod config;
mod html;
mod open_target;
mod protocol;
mod server;

use anyhow::Result;

fn main() -> Result<()> {
    let started = std::time::Instant::now();
    // 安装后的原生入口仍支持 npm 启动器的显式二进制覆盖。移除传递的覆盖以防递归。
    #[cfg(unix)]
    if let Some(bin) = std::env::var_os("AGENT_BROWSER_CLI_BIN").filter(|s| !s.is_empty()) {
        use std::os::unix::process::CommandExt;
        let exe = std::env::current_exe()?.canonicalize()?;
        if exe.ends_with("npm/bin/agent-browser-cli")
            && std::fs::canonicalize(&bin).ok().as_ref() != Some(&exe)
        {
            let error = std::process::Command::new(bin)
                .args(std::env::args_os().skip(1))
                .env_remove("AGENT_BROWSER_CLI_BIN")
                .env(
                    "AGENT_BROWSER_CLI_PACKAGE_DIR",
                    exe.parent().unwrap().parent().unwrap(),
                )
                .exec();
            return Err(error.into());
        }
    }
    cli::run_with_start(started)
}
