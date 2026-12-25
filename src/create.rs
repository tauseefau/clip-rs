use crate::{
    ai, media,
    state::{AppError, AppResult, AppState},
};
use axum::{
    extract::{Path as Param, State},
    http::StatusCode,
    Json,
};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{ffi::OsStr, path::{Path, PathBuf}, process::Stdio, time::Duration};
use tokio::{process::Command, sync::OnceCell, time::timeout};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Scene {
    text: String,
    sub: Option<String>,
    seconds: f64,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Story {
    scenes: Vec<Scene>,
    ground: String,
    ink: String,
    accent: String,
    narration: Option<String>,
}
fn invalid(reason: &str) -> AppError {
    AppError::new(StatusCode::UNPROCESSABLE_ENTITY, reason)
}
fn parse(reply: &str, seconds: u32) -> AppResult<Story> {
    if reply.len() > 200_000 {
        return Err(invalid("Composition exceeds 200 KB"));
    }
    let start = reply
        .find('{')
        .ok_or_else(|| invalid("Expected a JSON object"))?;
    let mut de = serde_json::Deserializer::from_str(&reply[start..]);
    let story=Story::deserialize(&mut de).map_err(|_|invalid("Expected scenes with text, optional sub and numeric seconds, three colours and optional narration"))?;
    if !(1..=12).contains(&story.scenes.len()) {
        return Err(invalid("Expected 1 to 12 scenes"));
    }
    for color in [&story.ground, &story.ink, &story.accent] {
        if color.len() != 7
            || !color.starts_with('#')
            || !color[1..].bytes().all(|c| c.is_ascii_hexdigit())
        {
            return Err(invalid("Colours must be #rrggbb"));
        }
    }
    for s in &story.scenes {
        if s.text.trim().is_empty() || s.text.chars().count() > 120 {
            return Err(invalid("Scene titles must be 1 to 120 characters"));
        }
        if s.sub.as_deref().unwrap_or_default().chars().count() > 160 {
            return Err(invalid("Subtitle exceeds 160 characters"));
        }
        if s.seconds <= 0. {
            return Err(invalid("Scene durations must be positive"));
        }
    }
    if (story.duration() - seconds as f64).abs() > 1. {
        return Err(invalid(
            "Scene durations must total the requested length within one second",
        ));
    }
    if story
        .narration
        .as_deref()
        .unwrap_or_default()
        .chars()
        .count()
        > 4000
    {
        return Err(invalid("Narration exceeds 4000 characters"));
    }
    Ok(story)
}
fn escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}
impl Story {
    fn duration(&self) -> f64 {
        self.scenes.iter().map(|s| s.seconds).sum()
    }
    /// `transition`: fade (through the background), slide, zoom or cut.
    fn html(&self, w: u32, h: u32, transition: &str) -> String {
        let mut cards = String::new();
        let mut js = String::new();
        let mut t = 0.;
        for (i, s) in self.scenes.iter().enumerate() {
            let d = s.seconds;
            let fade = (d / 4.).min(0.4);
            let end = t + d - fade;
            cards.push_str(&format!(r#"<section class="clip" id="scene{i}" data-start="{t}" data-duration="{d}" data-track-index="0"><div id="card{i}"><h1>{}</h1><p>{}</p></div></section>"#,escape(&s.text),escape(s.sub.as_deref().unwrap_or_default())));
            let (from, to) = match transition {
                "slide" => ("{xPercent:100,opacity:0}", "{xPercent:-100,opacity:0"),
                "zoom" => ("{scale:0.8,opacity:0}", "{scale:1.15,opacity:0"),
                "cut" => ("", ""),
                _ => ("{opacity:0}", "{opacity:0"),
            };
            if !from.is_empty() {
                let shown = if transition == "fade" || from == "{opacity:0}" { "{opacity:1" } else { "{xPercent:0,scale:1,opacity:1" };
                js.push_str(&format!("tl.fromTo('#card{i}',{from},{shown},duration:{fade},ease:'power2.out'}},{t}).to('#card{i}',{to},duration:{fade},ease:'power2.in'}},{end});"));
            }
            t += d;
        }
        let size = if w == h { 54 } else { 72 };
        format!(
            r#"<!doctype html><meta charset="utf-8"><script src="https://cdn.jsdelivr.net/npm/gsap@3.15.0/dist/gsap.min.js"></script>
<style>body{{margin:0}}#main{{position:relative;width:{w}px;height:{h}px;background:{};color:{}}}
section{{position:absolute;inset:0;display:grid;place-items:center;text-align:center;font-family:Arial,sans-serif}}
section div{{width:80%;overflow-wrap:anywhere}}h1{{font-size:{size}px;margin:0;line-height:1.1}}p{{font-size:36px;color:{};margin:24px 0 0}}p:empty{{display:none}}</style>
<div id="main" data-composition-id="main" data-start="0" data-duration="{t}" data-width="{w}" data-height="{h}">{cards}</div>
<script>window.__timelines=window.__timelines||{{}};const tl=gsap.timeline({{paused:true}});{js}window.__timelines["main"]=tl;</script>"#,
            self.ground, self.ink, self.accent
        )
    }
}
// Windows ships npx as a batch file, which CreateProcess only finds by its full name.
const NPX: &str = if cfg!(windows) { "npx.cmd" } else { "npx" };

fn command(name: &str, path: &OsStr) -> Command {
    let mut cmd = Command::new(name);
    cmd.env("PATH", path)
        .env_remove("KINEMARA_AI_KEY")
        .env_remove("CLIP_AI_KEY")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    cmd
}
async fn check(path: &OsStr) -> Result<(), &'static str> {
    for (name, args, msg) in [
        (
            "node",
            &["--version"][..],
            "Install Node.js to enable Create",
        ),
        (
            NPX,
            &["--yes", "hyperframes", "--version"][..],
            "Check npx and HyperFrames installation",
        ),
    ] {
        if !matches!(timeout(Duration::from_secs(300),command(name,path).args(args).status()).await,Ok(Ok(s)) if s.success())
        {
            return Err(msg);
        }
    }
    Ok(())
}
/// PATH for the render, with Kinemara's own ffmpeg folder first: HyperFrames finds ffmpeg/ffprobe on PATH only,
/// and the Windows build ships them next to kinemara.exe rather than installing them system-wide.
fn render_path_for(st: &AppState) -> std::ffi::OsString {
    let mut dirs: Vec<PathBuf> = st.ffmpeg.parent().filter(|d| !d.as_os_str().is_empty()).map(Path::to_path_buf).into_iter().collect();
    dirs.extend(std::env::split_paths(&path()));
    std::env::join_paths(dirs).unwrap_or_else(|_| path())
}

fn path() -> std::ffi::OsString {
    std::env::var_os("PATH").unwrap_or_default()
}
async fn tools() -> Result<(), &'static str> {
    // Remember only success: a slow first `npx` download must not switch Create off until restart.
    static READY: OnceCell<()> = OnceCell::const_new();
    if READY.initialized() {
        return Ok(());
    }
    check(&path()).await?;
    let _ = READY.set(());
    Ok(())
}
pub async fn available() -> Json<Value> {
    let result = tools().await;
    Json(json!({"available":result.is_ok(),"detail":result.err().unwrap_or("HyperFrames ready")}))
}
async fn render(dir: &Path, path: &OsStr, env: &[(&str, &OsStr)], limit: Duration) -> AppResult<()> {
    let mut cmd = command(NPX, path);
    cmd.envs(env.iter().copied());
    cmd.args(["--yes", "hyperframes", "render"])
        .arg(dir)
        .arg("-o")
        .arg(dir.join("render.mp4"))
        .args(["--quality", "draft"]);
    #[cfg(unix)]
    cmd.process_group(0);
    let mut child = cmd.spawn()?;
    match timeout(limit, child.wait()).await {
        Ok(Ok(s)) if s.success() => Ok(()),
        Ok(_) => Err(AppError::bad("HyperFrames render failed")),
        Err(_) => {
            #[cfg(unix)]
            if let Some(id) = child.id() {
                let _ = command("kill", path)
                    .args(["-KILL", "--", &format!("-{id}")])
                    .status()
                    .await;
            }
            let _ = child.kill().await;
            Err(AppError::bad("HyperFrames render timed out"))
        }
    }
}
#[derive(Deserialize)]
pub struct Input {
    prompt: String,
    seconds: u32,
    aspect: String,
    voiceover: bool,
    /// A track id from the music library, played under the video.
    #[serde(default)]
    music: Option<String>,
    /// How cards change: fade (default), slide, zoom or cut.
    #[serde(default)]
    transition: Option<String>,
}

/// ffmpeg args that give `video` its sound: voice and/or music (looped, quieter under a voice, faded out),
/// or a silent track when there is neither, so players and uploads always find audio.
fn mix_args(
    video: &std::path::Path,
    voice: Option<&std::path::Path>,
    music: Option<&std::path::Path>,
    seconds: f64,
    out: &std::path::Path,
) -> Vec<String> {
    let mut a: Vec<String> = vec!["-y".into(), "-i".into(), video.to_string_lossy().into()];
    if let Some(v) = voice {
        a.extend(["-i".into(), v.to_string_lossy().into()]);
    }
    if let Some(m) = music {
        a.extend(["-stream_loop".into(), "-1".into(), "-i".into(), m.to_string_lossy().into()]);
    }
    if voice.is_none() && music.is_none() {
        a.extend(["-f".into(), "lavfi".into(), "-i".into(), "anullsrc=r=48000:cl=stereo".into()]);
    }
    let fade = format!("afade=t=out:st={}:d=2", (seconds - 2.0).max(0.0));
    let filter = match (voice, music) {
        (Some(_), Some(_)) => format!(
            "[1:a]apad[v];[2:a]volume=0.2,{fade}[m];[v][m]amix=inputs=2:duration=first:normalize=0[a]"
        ),
        (Some(_), None) => "[1:a]apad[a]".into(),
        (None, Some(_)) => format!("[1:a]volume=0.8,{fade}[a]"),
        (None, None) => "[1:a]anull[a]".into(),
    };
    a.extend(
        ["-filter_complex", &filter, "-map", "0:v:0", "-map", "[a]", "-c:v", "copy", "-c:a", "aac", "-t"]
            .map(String::from),
    );
    a.extend([seconds.to_string(), out.to_string_lossy().into()]);
    a
}
pub async fn start(
    State(st): State<AppState>,
    Json(input): Json<Input>,
) -> AppResult<(StatusCode, Json<Value>)> {
    let (w, h) = match input.aspect.as_str() {
        "16:9" => (1920, 1080),
        "9:16" => (1080, 1920),
        "1:1" => (1080, 1080),
        _ => return Err(AppError::bad("Invalid aspect")),
    };
    if !matches!(input.transition.as_deref(), None | Some("fade" | "slide" | "zoom" | "cut")) {
        return Err(AppError::bad("Choose a transition: fade, slide, zoom or cut"));
    }
    if input.prompt.trim().is_empty() || !(5..=120).contains(&input.seconds) {
        return Err(AppError::bad("Enter a prompt and choose 5 to 120 seconds"));
    }
    if !ai::chat_ready(&ai::load(&st)) {
        return Err(AppError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "Choose a chat model in AI settings",
        ));
    }
    tools()
        .await
        .map_err(|m| AppError::new(StatusCode::SERVICE_UNAVAILABLE, m))?;
    let render_path = render_path_for(&st);
    queue(st, input, w, h, render_path).await
}

async fn queue(
    st: AppState,
    input: Input,
    w: u32,
    h: u32,
    render_path: std::ffi::OsString,
) -> AppResult<(StatusCode, Json<Value>)> {
    let track = match input.music.as_deref().filter(|id| !id.is_empty()) {
        Some(id) => Some(st.music_get(id).map_err(|_| AppError::bad("Music track not found"))?),
        None => None,
    };
    let narration = if input.voiceover {
        "Include narration fitting the duration (max 4000 characters)."
    } else {
        "Omit narration."
    };
    let instructions = format!(
        r##"Return only JSON, no HTML or JS: {{"scenes":[{{"text":"title","sub":"optional subtitle","seconds":5}}],"ground":"#102030","ink":"#ffffff","accent":"#ffeebb"}}. Use 1-12 scenes totalling {} seconds for {}. Max 120 characters per title and 160 per subtitle. Use hex colours. {narration} Narration is a top-level string named narration."##,
        input.seconds, input.aspect
    );
    let key = ai::key(&st);
    let reply = ai::chat(
        &st,
        vec![
            json!({"role":"system","content":instructions}),
            json!({"role":"user","content":input.prompt}),
        ],
    )
    .await?;
    let story = parse(&reply, input.seconds)?;
    if let Some(key) = key {
        if reply.contains(&key)
            || story.scenes.iter().any(|s| {
                s.text.contains(&key) || s.sub.as_ref().is_some_and(|sub| sub.contains(&key))
            })
            || story
                .narration
                .as_ref()
                .is_some_and(|text| text.contains(&key))
        {
            return Err(invalid("Unsafe provider response"));
        }
    }
    let html = story.html(w, h, input.transition.as_deref().unwrap_or("fade"));
    let job = uuid::Uuid::new_v4().to_string();
    let dir = st.data.join("projects").join(&job);
    tokio::fs::create_dir_all(&dir).await?;
    tokio::fs::write(dir.join("index.html"), html).await?;
    let response = json!({"job":job});
    st.creations
        .lock()
        .unwrap()
        .insert(job.clone(), json!({"state":"running"}));
    tokio::spawn(async move {
        let result = async {
            let narration = story
                .narration
                .as_deref()
                .filter(|s| input.voiceover && !s.trim().is_empty());
            let audio = dir.join("voice.mp3");
            if let Some(text) = narration {
                tokio::fs::write(&audio, ai::speech(&st, text, None).await?).await?;
            }
            // Point HyperFrames at Kinemara's own ffmpeg/ffprobe: its PATH search misses the bundled ffprobe on Windows.
            let tools = [
                ("HYPERFRAMES_FFMPEG_PATH", st.ffmpeg.as_os_str()),
                ("HYPERFRAMES_FFPROBE_PATH", st.ffprobe.as_os_str()),
            ];
            render(&dir, &render_path, &tools, Duration::from_secs(600)).await?;
            let video = dir.join("render.mp4");
            let duration = crate::util::ffprobe_duration(&st, &video).await;
            if !duration.is_finite() || duration <= 0.0 {
                return Err(AppError::bad("Cannot determine rendered video duration"));
            }
            let mixed = dir.join("mixed.mp4");
            let music = track.map(|t| st.music.join(format!("{}.{}", t.id, t.ext)));
            let args = mix_args(&video, narration.map(|_| audio.as_path()), music.as_deref(), duration, &mixed);
            crate::util::run(&st.ffmpeg, &args, None)
                .await
                .ok_or_else(|| AppError::bad("Could not add the sound"))?;
            let video = mixed;
            media::import_mp4(&st, &video, &story.scenes[0].text).await
        }
        .await;
        let status = match result {
            Ok(r) => json!({"state":"done","recording_id":r.id}),
            Err(e) => json!({"state":"error","error":e.message}),
        };
        st.creations.lock().unwrap().insert(job, status);
    });
    Ok((StatusCode::ACCEPTED, Json(response)))
}
pub async fn status(
    State(st): State<AppState>,
    Param(job): Param<String>,
) -> AppResult<Json<Value>> {
    st.creations
        .lock()
        .unwrap()
        .get(&job)
        .cloned()
        .map(Json)
        .ok_or_else(|| AppError::not_found("Create job not found"))
}
#[cfg(test)]
mod tests {
    use super::*;
    fn sample() -> Value {
        json!({"scenes":[{"text":"</script>&\"'","seconds":10}],"ground":"#142235","ink":"#ffffff","accent":"#ffee55"})
    }
    #[test]
    fn scene_json_is_validated() {
        assert!(parse(
            &format!("before ```json\n{}\n``` {}", sample(), sample()),
            10
        )
        .is_ok());
        for (pointer, value) in [
            ("/scenes", json!([])),
            ("/ground", json!("red")),
            ("/scenes/0/seconds", json!(8)),
            ("/scenes/0/text", json!("x".repeat(121))),
            ("/scenes/0/sub", json!("x".repeat(161))),
        ] {
            let mut v = sample();
            v["scenes"][0]["sub"] = json!("");
            *v.pointer_mut(pointer).unwrap() = value;
            assert_eq!(parse(&v.to_string(), 10).err().unwrap().status, 422);
        }
    }
    #[test]
    fn scene_text_is_escaped() {
        let html = parse(&sample().to_string(), 10).unwrap().html(1080, 1920, "fade");
        assert!(html.contains("&lt;/script&gt;&amp;&quot;&#39;"));
    }
    #[test]
    fn oversized_composition_is_refused() {
        assert_eq!(
            parse(&format!("{}{}", sample(), " ".repeat(205000)), 10)
                .err()
                .unwrap()
                .status,
            422
        );
    }
    #[tokio::test]
    async fn unavailable_without_node_explains() {
        let dir = tempfile::tempdir().unwrap();
        assert!(check(dir.path().as_os_str())
            .await
            .unwrap_err()
            .contains("Node"));
    }
    #[cfg(unix)]
    #[tokio::test]
    async fn render_timeout_reports_failure() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("npx");
        std::fs::write(&p, "#!/bin/sh\nexec /bin/sleep 5").unwrap();
        std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(render(
            dir.path(),
            dir.path().as_os_str(),
            &[],
            Duration::from_millis(100)
        )
        .await
        .unwrap_err()
        .message
        .contains("timed out"));
    }
    #[cfg(unix)]
    #[tokio::test]
    async fn render_uses_project_and_draft_output() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("npx");
        std::fs::write(
            &script,
            r#"#!/bin/sh
[ "$1 $2 $3" = "--yes hyperframes render" ] &&
[ "$5" = "-o" ] && [ "$6" = "$4/render.mp4" ] &&
[ "$7 $8" = "--quality draft" ] && printf ok > "$6"
"#,
        )
        .unwrap();
        std::fs::set_permissions(script, std::fs::Permissions::from_mode(0o755)).unwrap();
        render(dir.path(), dir.path().as_os_str(), &[], Duration::from_secs(2))
            .await
            .unwrap();
        assert_eq!(std::fs::read(dir.path().join("render.mp4")).unwrap(), b"ok");
    }
    fn p(s: &str) -> std::path::PathBuf {
        std::path::PathBuf::from(s)
    }
    #[test]
    fn card_transitions_change_the_animation() {
        let story = parse(&sample().to_string(), 10).unwrap();
        assert!(story.html(1920, 1080, "fade").contains("opacity:0"));
        assert!(story.html(1920, 1080, "slide").contains("xPercent:100"));
        assert!(story.html(1920, 1080, "zoom").contains("scale:0.8"));
        let cut = story.html(1920, 1080, "cut");
        assert!(!cut.contains("opacity:0") && !cut.contains("xPercent"), "a cut has no animation");
    }
    #[test]
    fn mix_without_sound_adds_a_silent_track() {
        let a = mix_args(&p("v.mp4"), None, None, 10.0, &p("o.mp4")).join(" ");
        assert!(a.contains("anullsrc"), "{a}");
        assert!(a.contains("-t 10"), "{a}");
    }
    #[test]
    fn mix_music_loops_and_fades_out() {
        let a = mix_args(&p("v.mp4"), None, Some(&p("m.mp3")), 10.0, &p("o.mp4")).join(" ");
        assert!(a.contains("-stream_loop -1 -i m.mp3"), "{a}");
        assert!(a.contains("afade=t=out:st=8"), "{a}");
    }
    #[test]
    fn mix_voice_and_music_puts_music_under_voice() {
        let a = mix_args(&p("v.mp4"), Some(&p("voice.mp3")), Some(&p("m.mp3")), 10.0, &p("o.mp4")).join(" ");
        assert!(a.contains("amix=inputs=2"), "{a}");
        assert!(a.find("voice.mp3").unwrap() < a.find("m.mp3").unwrap(), "{a}");
    }
    #[cfg(unix)]
    async fn run_job(voiceover: bool, with_music: bool) -> (AppState, Value, tempfile::TempDir) {
        use axum::{routing::post, Router};
        use std::os::unix::fs::PermissionsExt;
        let (dir, st) = crate::tests::test_state(None);
        let mut story = sample();
        story["narration"] = json!("Welcome");
        let router = Router::new().route(
            "/chat/completions",
            post(move || async move { Json(json!({"choices":[{"message":{"content":story.to_string()}}]})) }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        std::fs::write(
            st.data.join("ai.json"),
            json!({"preset":"custom","base_url":url,"chat_model":"chat","tts_model":"tts"}).to_string(),
        )
        .unwrap();
        let music = if with_music {
            let out = Command::new("ffmpeg")
                .args(["-loglevel", "error", "-f", "lavfi", "-i", "sine=duration=3", "-f", "mp3", "pipe:1"])
                .output()
                .await
                .unwrap();
            let id = "m1".to_string();
            std::fs::write(st.music.join("m1.mp3"), &out.stdout).unwrap();
            st.db.lock().unwrap().execute(
                "INSERT INTO music (id, name, ext, size) VALUES ('m1','bed','mp3',?1)",
                [out.stdout.len() as i64],
            ).unwrap();
            Some(id)
        } else {
            None
        };
        let script = dir.path().join("npx");
        std::fs::write(&script, "#!/bin/sh\nexec ffmpeg -f lavfi -i color=size=160x90:duration=10 -c:v mpeg4 \"$6\"\n").unwrap();
        std::fs::set_permissions(script, std::fs::Permissions::from_mode(0o755)).unwrap();
        let mut paths = vec![dir.path().to_owned()];
        paths.extend(std::env::split_paths(&path()));
        let input = Input { prompt: "intro".into(), aspect: "16:9".into(), seconds: 10, voiceover, music, transition: None };
        let (_, Json(result)) = queue(st.clone(), input, 1920, 1080, std::env::join_paths(paths).unwrap()).await.unwrap();
        let job = result["job"].as_str().unwrap().to_owned();
        let done = timeout(Duration::from_secs(20), async {
            loop {
                let Json(status) = status(State(st.clone()), Param(job.clone())).await.unwrap();
                if status["state"] != "running" {
                    break status;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await
        .unwrap();
        (st, done, dir)
    }
    #[cfg(unix)]
    #[tokio::test]
    async fn music_and_silent_jobs_have_an_audio_track() {
        for with_music in [true, false] {
            let (st, done, _dir) = run_job(false, with_music).await;
            assert_eq!(done["state"], "done", "{done}");
            let file = st.media.join(format!("{}.webm", done["recording_id"].as_str().unwrap()));
            assert!(crate::util::ffprobe_has_audio(&st, &file).await, "music={with_music}");
            assert!((crate::util::ffprobe_duration(&st, &file).await - 10.).abs() < 0.1);
        }
    }
    #[cfg(unix)]
    #[tokio::test]
    async fn unknown_music_track_is_rejected() {
        let (st, _dir) = {
            let (dir, st) = crate::tests::test_state(None);
            (st, dir)
        };
        let input = Input { prompt: "intro".into(), aspect: "16:9".into(), seconds: 10, voiceover: false, music: Some("nope".into()), transition: None };
        let err = queue(st, input, 1920, 1080, path()).await.unwrap_err();
        assert!(err.message.contains("Music track not found"), "{}", err.message);
    }
    #[cfg(unix)]
    #[tokio::test]
    async fn narrated_job_imports_with_audio() {
        use axum::{routing::post, Router};
        use std::os::unix::fs::PermissionsExt;
        let (dir, st) = crate::tests::test_state(None);
        let audio = Command::new("ffmpeg")
            .args([
                "-loglevel",
                "error",
                "-f",
                "lavfi",
                "-i",
                "sine=duration=1",
                "-f",
                "mp3",
                "pipe:1",
            ])
            .output()
            .await
            .unwrap();
        assert!(audio.status.success());
        let mut story = sample();
        story["narration"] = json!("Welcome");
        let router = Router::new()
            .route(
                "/chat/completions",
                post(move || async move {
                    Json(json!({"choices":[{"message":{"content":story.to_string()}}]}))
                }),
            )
            .route("/audio/speech", post(move || async move { audio.stdout }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        std::fs::write(
            st.data.join("ai.json"),
            json!({"preset":"custom","base_url":url,"chat_model":"chat","tts_model":"tts"})
                .to_string(),
        )
        .unwrap();
        std::fs::write(st.data.join("ai-key"), "mock-test-only").unwrap();
        let script = dir.path().join("npx");
        std::fs::write(
            &script,
            r#"#!/bin/sh
exec ffmpeg -f lavfi -i color=size=160x90:duration=10 -c:v mpeg4 "$6"
"#,
        )
        .unwrap();
        std::fs::set_permissions(script, std::fs::Permissions::from_mode(0o755)).unwrap();
        let mut paths = vec![dir.path().to_owned()];
        paths.extend(std::env::split_paths(&path()));
        let input = Input {
            prompt: "intro".into(),
            aspect: "16:9".into(),
            seconds: 10,
            voiceover: true,
            music: None,
            transition: None,
        };
        let (_, Json(result)) = queue(
            st.clone(),
            input,
            1920,
            1080,
            std::env::join_paths(paths).unwrap(),
        )
        .await
        .unwrap();
        let job = result["job"].as_str().unwrap();
        let done = timeout(Duration::from_secs(20), async {
            loop {
                let Json(status) = status(State(st.clone()), Param(job.into())).await.unwrap();
                if status["state"] != "running" {
                    break status;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await
        .unwrap();
        assert_eq!(done["state"], "done", "{done}");
        let recording = st
            .get_recording(done["recording_id"].as_str().unwrap())
            .unwrap();
        let file = st.media.join(format!("{}.webm", recording.id));
        assert!(crate::util::ffprobe_has_audio(&st, &file).await);
        assert!((crate::util::ffprobe_duration(&st, &file).await - 10.).abs() < 0.1);
    }
}
