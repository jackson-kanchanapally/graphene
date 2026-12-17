//! JavaScript for Maestro flows: `${…}`, `evalScript`, `assertTrue` and `runScript`, with `output`, `maestro`, `http`,
//! `json()`, `faker` and `console.log`. The engine is written in Rust, so it is the same on every computer.

#[cfg(feature = "js")]
use anyhow::Context as _;
use anyhow::{Result, bail};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
#[cfg(feature = "js")]
use std::sync::mpsc::channel;
use std::sync::mpsc::{Receiver, Sender};
use std::time::Duration;

use crate::expr::Val;

/// A script that takes longer than this does not end by itself.
const MOST: Duration = Duration::from_secs(120);

/// A piece of JavaScript and what it sees.
pub struct Job {
    pub code: String,
    /// The file it is from: runs on its own, as a function, so its variables stay its own.
    pub file: Option<PathBuf>,
    /// Variables by name; those without a value are `undefined` in the script.
    pub vars: Vec<(String, Option<String>)>,
    pub copied: String,
    pub platform: String,
    /// Only look whether it can be read.
    pub check: bool,
}

#[derive(Debug, Default)]
pub struct Done {
    pub val: Val,
    /// What it printed.
    pub logs: Vec<String>,
    /// `maestro.copiedText` afterwards.
    pub copied: String,
}

type Line = (Sender<Job>, Receiver<Result<Done>>);

/// The JavaScript of one flow. `output` lasts as long as this does, with everything in it, functions included.
#[derive(Default)]
pub struct Js(Mutex<Option<Line>>);

impl Js {
    pub fn run(&self, job: Job) -> Result<Done> {
        let mut line = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if line.is_none() {
            *line = Some(start()?);
        }
        let what = job.file.as_ref().map_or_else(|| job.code.clone(), |f| f.display().to_string());
        let Some((tx, rx)) = line.as_ref() else { bail!("no JavaScript engine") };
        let answer = tx.send(job).ok().and_then(|()| rx.recv_timeout(MOST).ok());
        let Some(done) = answer else {
            // (Its thread ends with the script; the next one starts afresh.)
            *line = None;
            bail!("`{}` did not end within {} s", crate::util::short(&what, 80), MOST.as_secs());
        };
        done
    }
}

/// Is this JavaScript that can be read? (For mistakes to show before the flow starts.)
pub fn check(code: &str, file: Option<&Path>) -> Result<()> {
    let job = Job {
        code: code.into(),
        file: file.map(Path::to_path_buf),
        vars: vec![],
        copied: String::new(),
        platform: String::new(),
        check: true,
    };
    Js::default().run(job).map(|_| ())
}

#[cfg(not(feature = "js"))]
fn start() -> Result<Line> {
    bail!("this graphene was built without JavaScript (the `js` feature)")
}

#[cfg(feature = "js")]
fn start() -> Result<Line> {
    let (tx, jobs) = channel::<Job>();
    let (answers, rx) = channel();
    // (The engine stays on one thread, and deeply nested code needs more stack than threads usually get.)
    std::thread::Builder::new()
        .name("javascript".into())
        .stack_size(32 << 20)
        .spawn(move || {
            let mut engine = engine::Engine::new();
            while let Ok(job) = jobs.recv() {
                let done = match &mut engine {
                    Ok(e) => e.run(&job),
                    Err(e) => Err(anyhow::anyhow!("JavaScript did not start: {e:#}")),
                };
                if answers.send(done).is_err() {
                    break;
                }
            }
        })
        .context("no thread for JavaScript")?;
    Ok((tx, rx))
}

#[cfg(feature = "js")]
mod engine {
    use super::{Done, Job, http};
    use crate::expr::Val;
    use anyhow::{Result, anyhow};
    use boa_engine::object::builtins::JsFunction;
    use boa_engine::property::PropertyKey;
    use boa_engine::{Context, JsNativeError, JsResult, JsString, JsValue, NativeFunction, Script, Source, js_string};
    use std::cell::RefCell;

    thread_local! {
        static PRINTED: RefCell<Vec<String>> = const { RefCell::new(vec![]) };
        static FOLDER: RefCell<std::path::PathBuf> = RefCell::default();
    }

    pub struct Engine(Context);

    fn key(name: &str) -> PropertyKey {
        PropertyKey::from(JsString::from(name))
    }

    fn text(args: &[JsValue], i: usize, ctx: &mut Context) -> JsResult<String> {
        Ok(args.get(i).cloned().unwrap_or_default().to_string(ctx)?.to_std_string_lossy())
    }

    impl Engine {
        pub fn new() -> Result<Engine> {
            let mut ctx = Context::default();
            let limits = ctx.runtime_limits_mut();
            // (A loop that waits for a point in time goes round a lot; one that never ends stops some time after it was
            // given up on.)
            limits.set_loop_iteration_limit(5_000_000_000);
            limits.set_recursion_limit(2000);
            let log = NativeFunction::from_fn_ptr(|_, args, ctx| {
                let line = text(args, 0, ctx)?;
                PRINTED.with_borrow_mut(|p| p.push(line));
                Ok(JsValue::undefined())
            });
            let ask = NativeFunction::from_fn_ptr(|_, args, ctx| {
                let (method, url, what) = (text(args, 0, ctx)?, text(args, 1, ctx)?, text(args, 2, ctx)?);
                let folder = FOLDER.with_borrow(Clone::clone);
                match http::request(&method, &url, &what, &folder) {
                    Ok(r) => Ok(JsString::from(r).into()),
                    Err(e) => Err(JsNativeError::error().with_message(format!("{method} {url}: {e:#}")).into()),
                }
            });
            let fail = |e: boa_engine::JsError| anyhow!("{e}");
            ctx.register_global_callable(js_string!("__log"), 1, log).map_err(fail)?;
            ctx.register_global_callable(js_string!("__http"), 3, ask).map_err(fail)?;
            ctx.eval(Source::from_bytes(include_str!("js_prelude.js"))).map_err(fail)?;
            Ok(Engine(ctx))
        }

        pub fn run(&mut self, job: &Job) -> Result<Done> {
            let src = match &job.file {
                Some(_) => format!("(function () {{{}\n}}).call(globalThis)", job.code),
                // (In a block: `const x` can be said again by the next one.)
                None => format!("{{{}\n}}", job.code),
            };
            let name = job.file.as_ref().and_then(|f| f.file_name()).map(|f| f.to_string_lossy().to_string());
            let wrong = |e: boa_engine::JsError| match &name {
                Some(n) => anyhow!("{n}: {e}"),
                None => anyhow!("`{}`: {e}", job.code),
            };
            let ctx = &mut self.0;
            let script = Script::parse(Source::from_bytes(&src), None, ctx).map_err(wrong)?;
            if job.check {
                return Ok(Done::default());
            }
            let world = ctx.global_object();
            let mut given = vec![];
            let mut set_up = |ctx: &mut Context| -> JsResult<()> {
                for (name, value) in &job.vars {
                    match value {
                        Some(v) => world.set(key(name), JsString::from(v.as_str()), false, ctx)?,
                        None if world.has_property(key(name), ctx)? => continue,
                        None => world.set(key(name), JsValue::undefined(), false, ctx)?,
                    };
                    given.push(name);
                }
                let maestro = boa_engine::object::ObjectInitializer::new(ctx)
                    .property(js_string!("platform"), JsString::from(job.platform.as_str()), Default::default())
                    .build();
                maestro.create_data_property(key("copiedText"), JsString::from(job.copied.as_str()), ctx)?;
                world.set(key("maestro"), maestro, false, ctx).map(|_| ())
            };
            set_up(ctx).map_err(wrong)?;
            FOLDER.set(job.file.as_ref().and_then(|f| f.parent()).map(|p| p.to_path_buf()).unwrap_or_default());
            PRINTED.take();
            let out = script.evaluate(ctx).and_then(|v| {
                ctx.run_jobs();
                Ok(Val { text: show(&v, ctx)?, truthy: v.to_boolean(), missing: v.is_null_or_undefined() })
            });
            let copied = world
                .get(key("maestro"), ctx)
                .ok()
                .and_then(|m| m.as_object().cloned())
                .and_then(|m| m.get(key("copiedText"), ctx).ok())
                .and_then(|t| t.to_string(ctx).ok())
                .map(|t| t.to_std_string_lossy());
            for name in given {
                let _ = world.delete_property_or_throw(key(name), ctx);
            }
            Ok(Done { val: out.map_err(wrong)?, logs: PRINTED.take(), copied: copied.unwrap_or_default() })
        }
    }

    /// A value as text; what has parts, as JSON.
    fn show(v: &JsValue, ctx: &mut Context) -> JsResult<String> {
        if v.as_object().is_some_and(|o| JsFunction::from_object(o.clone()).is_none()) {
            if let Ok(j) = v.to_json(ctx) {
                return Ok(j.to_string());
            }
        }
        Ok(v.to_string(ctx)?.to_std_string_lossy())
    }
}

#[cfg(feature = "js")]
mod http {
    use anyhow::{Context, Result};
    use serde_json::{Value, json};
    use std::path::Path;
    use std::time::Duration;

    /// `ask`: `{headers: {}, body: "…" | null, form: [{name, value} | {name, file, type}] | null}`.
    pub fn request(method: &str, url: &str, ask: &str, folder: &Path) -> Result<String> {
        let ask: Value = serde_json::from_str(ask)?;
        let mut req = ureq::http::Request::builder().method(method).uri(url);
        for (k, v) in ask["headers"].as_object().into_iter().flatten() {
            req = req.header(k, v.as_str().unwrap_or_default());
        }
        let body = match ask["form"].as_array() {
            Some(parts) => {
                let (edge, body) = form(parts, folder)?;
                req = req.header("content-type", format!("multipart/form-data; boundary={edge}"));
                Some(body)
            }
            None => ask["body"].as_str().map(|b| b.as_bytes().to_vec()),
        };
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .http_status_as_error(false)
            .allow_non_standard_methods(true)
            .timeout_global(Some(Duration::from_secs(60)))
            .build()
            .into();
        let mut resp = match body {
            Some(b) => agent.run(req.body(b)?)?,
            None => agent.run(req.body(())?)?,
        };
        let mut headers = serde_json::Map::new();
        for name in resp.headers().keys() {
            let all: Vec<_> = resp.headers().get_all(name).iter().map(|v| String::from_utf8_lossy(v.as_bytes())).collect();
            headers.insert(name.to_string(), json!(all.join(",")));
        }
        let status = resp.status();
        let body = resp.body_mut().with_config().limit(64 << 20).lossy_utf8(true).read_to_string()?;
        Ok(json!({ "ok": status.is_success(), "status": status.as_u16(), "body": body, "headers": headers }).to_string())
    }

    fn form(parts: &[Value], folder: &Path) -> Result<(String, Vec<u8>)> {
        let edge = format!("graphene-{:x}", crate::util::now_ms());
        let mut out = vec![];
        let name = |s: &str| s.replace('"', "%22").replace(['\r', '\n'], " ");
        for p in parts {
            let field = name(p["name"].as_str().unwrap_or_default());
            out.extend(format!("--{edge}\r\nContent-Disposition: form-data; name=\"{field}\"").bytes());
            if let Some(file) = p["file"].as_str() {
                let path = folder.join(file);
                let data = std::fs::read(&path).with_context(|| path.display().to_string())?;
                let shown = name(&path.file_name().unwrap_or_default().to_string_lossy());
                let kind = name(p["type"].as_str().unwrap_or("application/octet-stream"));
                out.extend(format!("; filename=\"{shown}\"\r\nContent-Type: {kind}\r\n\r\n").bytes());
                out.extend(data);
            } else {
                out.extend(format!("\r\n\r\n{}", p["value"].as_str().unwrap_or_default()).bytes());
            }
            out.extend(b"\r\n");
        }
        out.extend(format!("--{edge}--\r\n").bytes());
        Ok((edge, out))
    }
}

#[cfg(all(test, feature = "js"))]
mod tests {
    use super::*;

    fn job(code: &str, file: Option<&str>, vars: &[(&str, &str)]) -> Job {
        Job {
            code: code.into(),
            file: file.map(PathBuf::from),
            vars: vars.iter().map(|(k, v)| (k.to_string(), Some(v.to_string()))).collect(),
            copied: "12.50".into(),
            platform: "ios".into(),
            check: false,
        }
    }

    #[test]
    fn scripts_share_output_and_nothing_else() {
        let js = Js::default();
        let file = "var n = MY_NAME.toUpperCase(); output.user = { name: n, age: 5 }; output.tools = { twice: (x) => x * 2 }";
        js.run(job(file, Some("a.js"), &[("MY_NAME", "john")])).unwrap();
        let val = |code: &str| js.run(job(code, None, &[])).unwrap().val;
        assert_eq!(val("output.user.name").text, "JOHN");
        // Numbers stay numbers, and functions stay functions.
        assert_eq!(val("output.user.age + 1").text, "6");
        assert_eq!(val("output.tools.twice(21)").text, "42");
        assert_eq!(val("typeof n + typeof MY_NAME").text, "undefinedundefined");
        assert_eq!(val("output.user").text, r#"{"age":5,"name":"JOHN"}"#);
        assert!(val("output.none").missing && !val("output.none").truthy);
        assert!(val("maestro.platform == 'ios' && maestro.copiedText > 12").truthy);
        for _ in 0..2 {
            assert_eq!(val("const a = [1, 2, 3].map(x => x * 2); `${a.join('-')}`").text, "2-4-6");
        }
    }

    #[test]
    fn prints_copies_and_explains_mistakes() {
        let js = Js::default();
        let done = js.run(job("console.log('a', {b: 1}, 2); maestro.copiedText = 'new'", Some("a.js"), &[])).unwrap();
        assert_eq!((done.logs, done.copied.as_str()), (vec!["a {\"b\":1} 2".to_string()], "new"));
        let wrong = |code: &str, file| format!("{:#}", js.run(job(code, file, &[])).unwrap_err());
        assert!(wrong("nope.x", None).contains("nope is not defined"));
        assert!(wrong("throw new Error('no user')", Some("dir/seed.js")).contains("seed.js: Error: no user"));
        assert!(check("output.x = ", None).is_err() && check("return 1 +", Some(Path::new("a.js"))).is_err());
        check("output.x = 1 // set", None).unwrap();
    }

    #[test]
    fn makes_up_data() {
        let js = Js::default();
        let text = |code: &str| js.run(job(code, None, &[])).unwrap().val.text;
        assert!(text("faker.internet().emailAddress()").ends_with("@example.com"));
        assert_eq!(text("faker.number().digits(5)").len(), 5);
        assert!(text("faker.expression('#{name.fullName} lives in #{address.city}')").contains(" lives in "));
        let n: u32 = text("faker.expression(\"#{number.numberBetween '1' '10'}\")").parse().unwrap();
        assert!((1..10).contains(&n));
        assert!(format!("{:#}", js.run(job("faker.name().shoeSize()", None, &[])).unwrap_err()).contains("faker.name().shoeSize()"));
    }

    #[test]
    fn calls_an_api() {
        use std::io::{Read, Write};
        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", server.local_addr().unwrap());
        let seen = std::thread::spawn(move || {
            let mut all = vec![];
            for reply in ["201 Created\r\nX-Id: 7\r\nContent-Length: 12\r\n\r\n{\"name\":\"a\"}", "404 Gone\r\nContent-Length: 0\r\n\r\n"] {
                let (mut s, _) = server.accept().unwrap();
                s.set_read_timeout(Some(Duration::from_millis(300))).unwrap();
                let (mut got, mut buf) = (String::new(), [0; 4096]);
                while let Ok(n) = s.read(&mut buf) {
                    if n == 0 {
                        break;
                    }
                    got.push_str(&String::from_utf8_lossy(&buf[..n]));
                }
                s.write_all(format!("HTTP/1.1 {reply}").as_bytes()).unwrap();
                all.push(got);
            }
            all
        });
        let code = "const r = http.post(URL, { headers: { Authorization: 'Bearer x' }, body: JSON.stringify({ a: 1 }) });
            output.r = [r.ok, r.status, json(r.body).name, r.headers['x-id']].join();
            const f = http.request(URL, { method: 'PATCH', multipartForm: { kind: 'import' } });
            output.f = [f.ok, f.status].join()";
        let js = Js::default();
        js.run(job(code, Some("a.js"), &[("URL", &url)])).unwrap();
        assert_eq!(js.run(job("output.r + ' ' + output.f", None, &[])).unwrap().val.text, "true,201,a,7 false,404");
        let seen = seen.join().unwrap();
        assert!(seen[0].starts_with("POST / ") && seen[0].contains("Bearer x") && seen[0].ends_with("{\"a\":1}"), "{seen:?}");
        assert!(seen[1].starts_with("PATCH / ") && seen[1].contains("name=\"kind\"\r\n\r\nimport\r\n"), "{seen:?}");
    }
}
