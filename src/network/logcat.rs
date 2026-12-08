//! Parse OkHttp `HttpLoggingInterceptor` (Level.HEADERS / BODY) output from
//! `adb logcat -v threadtime`. Requests and responses are logged on the same
//! thread, so they are paired by thread id.

use super::Exchange;
use std::collections::HashMap;

struct Line<'a> {
    tid: &'a str,
    ms: u64,
    msg: &'a str,
}

fn parse_line(l: &str) -> Option<Line<'_>> {
    // "12-08 17:44:01.123  1234  5678 I okhttp.OkHttpClient: --> POST https://..."
    let mut it = l.split_whitespace();
    let _date = it.next()?;
    let time = it.next()?;
    let _pid = it.next()?;
    let tid = it.next()?;
    let msg = l.split_once(": ").map(|x| x.1)?;
    let ms = {
        let (hms, frac) = time.split_once('.').unwrap_or((time, "0"));
        let p: Vec<u64> = hms.split(':').filter_map(|x| x.parse().ok()).collect();
        if p.len() == 3 { (p[0] * 3600 + p[1] * 60 + p[2]) * 1000 + frac.parse::<u64>().unwrap_or(0) } else { 0 }
    };
    Some(Line { tid, ms, msg })
}

#[derive(PartialEq)]
enum Phase {
    Req,
    Resp,
}

fn is_header(s: &str) -> bool {
    s.split_once(": ").is_some_and(|(k, _)| !k.is_empty() && k.len() < 64 && k.chars().all(|c| c.is_ascii_alphanumeric() || c == '-'))
}

pub fn parse(text: &str) -> Vec<Exchange> {
    let mut done: Vec<Exchange> = vec![];
    let mut open: HashMap<String, (Exchange, Phase, bool)> = HashMap::new(); // tid -> (exchange, phase, body_started)
    let today = crate::util::now_ms() / 86_400_000 * 86_400_000;
    for raw in text.lines() {
        let Some(l) = parse_line(raw) else { continue };
        let msg = l.msg;
        if let Some(rest) = msg.strip_prefix("--> ") {
            if rest.starts_with("END") {
                if let Some(e) = open.get_mut(l.tid) {
                    e.2 = false;
                }
                continue;
            }
            let mut p = rest.splitn(3, ' ');
            let (Some(method), Some(url)) = (p.next(), p.next()) else { continue };
            let ex = Exchange {
                id: 0,
                started_ms: today + l.ms,
                method: method.into(),
                url: url.into(),
                source: "logcat".into(),
                ..Default::default()
            };
            if let Some((prev, _, _)) = open.remove(l.tid) {
                done.push(prev);
            }
            open.insert(l.tid.to_string(), (ex, Phase::Req, false));
        } else if let Some(rest) = msg.strip_prefix("<-- ") {
            if rest.starts_with("END") {
                if let Some((ex, _, _)) = open.remove(l.tid) {
                    done.push(ex);
                }
                continue;
            }
            let Some(entry) = open.get_mut(l.tid) else { continue };
            let ex = &mut entry.0;
            entry.1 = Phase::Resp;
            entry.2 = false;
            if let Some(err) = rest.strip_prefix("HTTP FAILED: ") {
                ex.status = 0;
                ex.error = Some(err.to_string());
                ex.duration_ms = (today + l.ms).saturating_sub(ex.started_ms);
                let (ex, _, _) = open.remove(l.tid).unwrap();
                done.push(ex);
                continue;
            }
            // "200 OK https://... (123ms)" or "200 https://... (123ms)"
            ex.status = rest.split_whitespace().next().and_then(|s| s.parse().ok()).unwrap_or(0);
            if let Some(d) = rest.rsplit('(').next().and_then(|s| s.strip_suffix("ms)")) {
                ex.duration_ms = d.trim().parse().unwrap_or(0);
            }
        } else if let Some(entry) = open.get_mut(l.tid) {
            let (ex, phase, body) = entry;
            if msg.trim().is_empty() {
                *body = true;
                continue;
            }
            let target_body = if *phase == Phase::Req { &mut ex.req_body } else { &mut ex.resp_body };
            if !*body && is_header(msg) {
                let (k, v) = msg.split_once(": ").unwrap();
                if *phase == Phase::Req { ex.req_headers.push((k.into(), v.into())) } else { ex.resp_headers.push((k.into(), v.into())) }
            } else {
                *body = true;
                if !target_body.is_empty() {
                    target_body.push('\n');
                }
                target_body.push_str(msg);
            }
        }
    }
    // Requests still awaiting a response are left out until they complete.
    done.sort_by_key(|e| e.started_ms);
    for (i, e) in done.iter_mut().enumerate() {
        e.id = i as u64 + 1;
    }
    done
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_okhttp() {
        let log = "\
12-08 10:00:00.100  100  200 I okhttp.OkHttpClient: --> POST https://api.x.com/login\n\
12-08 10:00:00.101  100  200 I okhttp.OkHttpClient: Content-Type: application/json\n\
12-08 10:00:00.102  100  200 I okhttp.OkHttpClient: \n\
12-08 10:00:00.103  100  200 I okhttp.OkHttpClient: {\"email\":\"a@b.c\"}\n\
12-08 10:00:00.104  100  200 I okhttp.OkHttpClient: --> END POST (17-byte body)\n\
12-08 10:00:00.105  100  300 I okhttp.OkHttpClient: --> GET https://api.x.com/feed\n\
12-08 10:00:00.106  100  300 I okhttp.OkHttpClient: --> END GET\n\
12-08 10:00:00.500  100  200 I okhttp.OkHttpClient: <-- 500 Internal Server Error https://api.x.com/login (395ms)\n\
12-08 10:00:00.501  100  200 I okhttp.OkHttpClient: content-type: application/json\n\
12-08 10:00:00.502  100  200 I okhttp.OkHttpClient: \n\
12-08 10:00:00.503  100  200 I okhttp.OkHttpClient: {\"error\":\"db down\"}\n\
12-08 10:00:00.504  100  200 I okhttp.OkHttpClient: <-- END HTTP (19-byte body)\n\
12-08 10:00:05.105  100  300 I okhttp.OkHttpClient: <-- HTTP FAILED: java.net.SocketTimeoutException: timeout\n";
        let ex = parse(log);
        assert_eq!(ex.len(), 2);
        let login = ex.iter().find(|e| e.url.ends_with("/login")).unwrap();
        assert_eq!(login.status, 500);
        assert_eq!(login.duration_ms, 395);
        assert_eq!(login.req_body, "{\"email\":\"a@b.c\"}");
        assert_eq!(login.resp_body, "{\"error\":\"db down\"}");
        assert_eq!(login.req_headers[0].0, "Content-Type");
        let feed = ex.iter().find(|e| e.url.ends_with("/feed")).unwrap();
        assert_eq!(feed.status, 0);
        assert!(feed.error.as_ref().unwrap().contains("timeout"));
    }
}
