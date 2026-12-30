// 仅供基准。用独立 Chrome 的调试管道直连 CDP，不开放端口，也不附加已有标签。
#[cfg(not(unix))]
fn main() {
    eprintln!("本实验需要 Unix 文件描述符");
}
#[cfg(unix)]
fn main() -> anyhow::Result<()> {
    bench::run()
}
#[cfg(unix)]
mod bench {
    use anyhow::{ensure, Result};
    use serde_json::{json, Value};
    use std::{
        env,
        io::{BufRead, BufReader, Write},
        os::{
            fd::AsRawFd,
            unix::{net::UnixStream, process::CommandExt},
        },
        process::{Child, Command, Stdio},
        time::{Duration, Instant},
    };
    struct Pipe {
        process: Child,
        input: BufReader<UnixStream>,
        output: UnixStream,
        id: u64,
        session: Option<String>,
        events: usize,
    }
    impl Drop for Pipe {
        fn drop(&mut self) {
            let _ = self.process.kill();
            let _ = self.process.wait();
        }
    }
    impl Pipe {
        fn start() -> Result<Self> {
            let profile = env::temp_dir().join(format!("abc-pipe-{}", uuid::Uuid::new_v4()));
            std::fs::create_dir(&profile)?;
            eprintln!("独立测试配置 {}", profile.display());
            let (client, chrome) = UnixStream::pair()?;
            client.set_read_timeout(Some(Duration::from_secs(30)))?;
            let fd = chrome.as_raw_fd();
            let mut cmd = Command::new(env::var("CHROME")?);
            cmd.args([
                "--headless=new",
                "--use-mock-keychain",
                "--no-first-run",
                "--no-default-browser-check",
                "--disable-background-networking",
                "--remote-debugging-pipe",
                "--window-size=1440,900",
            ])
            .arg(format!("--user-data-dir={}", profile.display()))
            .arg("about:blank")
            .stderr(Stdio::null());
            // Chrome 从 3 读指令，向 4 写结果。先复制至高位，防止原 fd 恰好与目标重合。
            unsafe {
                cmd.pre_exec(move || {
                    let copy = libc::fcntl(fd, libc::F_DUPFD_CLOEXEC, 5);
                    if copy < 0 || libc::dup2(copy, 3) < 0 || libc::dup2(copy, 4) < 0 {
                        return Err(std::io::Error::last_os_error());
                    }
                    Ok(())
                });
            }
            Ok(Self {
                process: cmd.spawn()?,
                input: BufReader::new(client.try_clone()?),
                output: client,
                id: 0,
                session: None,
                events: 0,
            })
        }
        fn call(&mut self, method: &str, params: Value) -> Result<(Value, usize, f64, f64)> {
            self.id += 1;
            let mut msg = json!({"id":self.id,"method":method,"params":params});
            if let Some(s) = &self.session {
                msg["sessionId"] = json!(s);
            }
            let start = Instant::now();
            serde_json::to_writer(&mut self.output, &msg)?;
            self.output.write_all(&[0])?;
            let mut buf = Vec::new();
            loop {
                buf.clear();
                ensure!(self.input.read_until(0, &mut buf)? > 0, "Chrome 管道关闭");
                buf.pop();
                let recv = start.elapsed().as_secs_f64() * 1000.;
                let mut v: Value = serde_json::from_slice(&buf)?;
                if v["method"] == "Accessibility.nodesUpdated" {
                    self.events += 1;
                }
                if v["id"] != self.id {
                    continue;
                }
                ensure!(v["error"].is_null(), "{method}: {}", v["error"]);
                return Ok((
                    v["result"].take(),
                    buf.len(),
                    recv,
                    start.elapsed().as_secs_f64() * 1000.,
                ));
            }
        }
        fn js(&mut self, expression: &str) -> Result<Value> {
            let mut r = self
                .call(
                    "Runtime.evaluate",
                    json!({"expression":expression,"returnByValue":true,"awaitPromise":true}),
                )?
                .0;
            ensure!(r["exceptionDetails"].is_null(), "页面求值失败");
            Ok(r["result"]["value"].take())
        }
    }
    pub fn run() -> Result<()> {
        let mut p = Pipe::start()?;
        let url = env::args()
            .nth(1)
            .unwrap_or_else(|| "https://www.w3.org/TR/PNG/".into());
        ensure!(
            url == "https://www.w3.org/TR/PNG/" || url.starts_with("http://127.0.0.1:"),
            "仅允许指定公开规范或本地基准页"
        );
        let id = p
            .call("Target.createTarget", json!({"url":"about:blank"}))?
            .0["targetId"]
            .take();
        p.session = Some(
            p.call(
                "Target.attachToTarget",
                json!({"targetId":id,"flatten":true}),
            )?
            .0["sessionId"]
                .as_str()
                .unwrap()
                .into(),
        );
        let nav = p.call("Page.navigate", json!({"url":url}))?.0;
        ensure!(nav["errorText"].is_null(), "{}", nav["errorText"]);
        let start = Instant::now();
        let ready = if url.starts_with("http:") {
            "document.querySelector('tbody tr') !== null"
        } else {
            "document.links.length > 0"
        };
        while p.js(&format!("document.readyState==='complete' && {ready}"))? != true {
            ensure!(start.elapsed().as_secs() < 25, "页面未就绪");
            std::thread::sleep(Duration::from_millis(100));
        }
        println!(
            "DOM/链接 {}",
            p.js("[document.getElementsByTagName('*').length,document.links.length]")?
        );
        let target = p
            .call(
                "Runtime.evaluate",
                json!({"expression":"document.querySelector('button,a[href]')"}),
            )?
            .0["result"]["objectId"]
            .take();
        let mut expected = None;
        for (label, method, params) in [
            ("full", "getFullAXTree", json!({})),
            ("depth3", "getFullAXTree", json!({"depth":3})),
            ("partial", "getPartialAXTree", json!({"objectId":target})),
            (
                "query",
                "queryAXTree",
                json!({"objectId":null,"role":"link"}),
            ),
            ("enabled", "getFullAXTree", json!({})),
        ] {
            if label == "enabled" {
                p.call("Accessibility.enable", json!({}))?;
            }
            let mut params = params;
            if label == "query" {
                params["objectId"] = p
                    .call("Runtime.evaluate", json!({"expression":"document"}))?
                    .0["result"]["objectId"]
                    .take();
            }
            let mut times = Vec::new();
            let mut raw = Vec::new();
            let mut count = 0;
            let mut bytes = 0;
            for i in 0..11 {
                let (result, size, read, total) =
                    p.call(&format!("Accessibility.{method}"), params.clone())?;
                let nodes = result["nodes"].as_array().unwrap();
                count = nodes.len();
                bytes = size;
                if label == "full" || label == "enabled" {
                    let roles: Vec<_> = nodes
                        .iter()
                        .filter(|n| n["ignored"] == false)
                        .map(|n| {
                            (
                                &n["role"]["value"],
                                &n["name"]["value"],
                                &n["backendDOMNodeId"],
                            )
                        })
                        .collect();
                    let key = serde_json::to_vec(&roles)?;
                    if let Some(ref old) = expected {
                        ensure!(*old == key, "完整树内容不一致")
                    } else {
                        expected = Some(key)
                    }
                }
                if i > 0 {
                    times.push(total);
                    raw.push(read)
                } else {
                    println!("{label} first={total:.1}")
                }
            }
            times.sort_by(f64::total_cmp);
            raw.sort_by(f64::total_cmp);
            println!("{label} nodes={count} bytes={bytes} receive_p50={:.1} parsed_p50={:.1} parsed_p95={:.1}",(raw[4]+raw[5])/2.,(times[4]+times[5])/2.,times[9]);
        }
        // 只在自己的本地页面上测试订阅，比较全树、显式请求节点后的事件覆盖。
        if url.starts_with("http:") {
            for i in 1..=2 {
                if i == 2 {
                    p.call(
                        "Accessibility.getAXNodeAndAncestors",
                        json!({"objectId":target}),
                    )?;
                }
                p.events = 0;
                p.js(&format!("document.querySelector('button,a[href]').setAttribute('aria-label','测试{i}');true"))?;
                std::thread::sleep(Duration::from_millis(650));
                p.js("true")?;
                println!("round {i} updated_events={}", p.events);
            }
        }
        p.session = None;
        let _ = p.call("Browser.close", json!({}));
        let _ = p.process.wait();
        Ok(())
    }
}
