//! A scripted driver: explore the UI from a text file, without recompiling.
//!
//! ```text
//! ROHDITOR_RAW=photo.ARW ROHDITOR_SCRIPT=script.txt \
//!     cargo test driver -- --ignored --nocapture
//! ```
//!
//! One command per line, `#` starts a comment. `SEL` is a test id such as `section:Defringe`
//! (see the `.txt` list written next to each screenshot). Offsets are logical pixels.
//!
//! ```text
//! window 1440 1800        # first line only; the default is 1440 900
//! open A.ARW              # A.ARW or B.ARW: copies of ROHDITOR_RAW in a scratch folder,
//!                         # or a file of ROHDITOR_PHOTOS by its name
//! folder                  # add the scratch folder to the file tree
//! click SEL [DX DY]       # at the center of SEL, or (DX, DY) from it
//! rightclick SEL
//! select SEL              # click with the secondary key, to add a photo to the selection
//! hover SEL               # moves the pointer to the center of SEL
//! drag SEL DX DY          # press at the center of SEL, move by (DX, DY), release
//! press SEL               # press without releasing, for shots in the middle of a drag
//! move DX DY              # move the pointer; drags while a press is held
//! release
//! scroll SEL DX DY        # wheel over SEL; positive DY scrolls up
//! keys secondary-f m o i r e   # keystrokes, as in the compiled tests
//! import-lut FILE         # import a .cube file of the scratch folder, as the file dialog does
//! install-plugin FILE     # install a plugin archive of the scratch folder, and accept it
//! agent MESSAGE           # open the closed agent panel with the fake agent of
//!                         # `rohditor-agent`, send it MESSAGE and wait until it asks for
//!                         # permission
//! shot NAME               # NAME.png and NAME.txt, after the preview and the thumbnails
//!                         # have settled
//! ```
//!
//! `ROHDITOR_PHOTOS=DIR` replaces `ROHDITOR_RAW`: the scratch folder gets a copy of every file in
//! DIR under its own name, so that screenshots show a real folder.
//!
//! With `ROHDITOR_NEURAL_MODEL` set to a `model.onnx`, the neural demosaic is selected.
//!
//! Output goes to `ROHDITOR_SHOTS`, or `rohditor-desktop-shots` in the temp directory. A failing
//! step also writes `error.png` and `error.txt`.

use std::fmt::Write as _;

use super::*;

#[derive(Debug, PartialEq)]
enum Step {
    Window(Size<Pixels>),
    Open(String),
    Folder,
    Click(String, Point<Pixels>),
    RightClick(String),
    Select(String),
    Hover(String),
    Drag(String, Point<Pixels>),
    Press(String),
    Move(Point<Pixels>),
    Release,
    Scroll(String, Point<Pixels>),
    Keys(String),
    ImportLut(String),
    InstallPlugin(String),
    Agent(String),
    Shot(String),
}

/// The steps with the line they came from.
type Script = Vec<(usize, Step)>;

fn parse(text: &str) -> Result<Script, String> {
    let mut script = Script::new();
    for (index, line) in text.lines().enumerate() {
        let number = index + 1;
        let line = line.split('#').next().unwrap_or_default().trim();
        if line.is_empty() {
            continue;
        }
        let step = parse_line(line, script.is_empty())
            .map_err(|problem| format!("line {number}: {problem}"))?;
        script.push((number, step));
    }
    Ok(script)
}

fn parse_line(line: &str, first: bool) -> Result<Step, String> {
    let (command, rest) = line.split_once(char::is_whitespace).unwrap_or((line, ""));
    let words: Vec<&str> = rest.split_whitespace().collect();
    let number = |word: &str| {
        word.parse::<f32>()
            .map_err(|_| format!("`{word}` is not a number"))
    };
    let selector = |words: &[&str]| match words {
        [name] => Ok(name.to_string()),
        _ => Err(format!("{command} takes one selector")),
    };
    let offset = |words: &[&str]| match words {
        [dx, dy] => Ok(point(px(number(dx)?), px(number(dy)?))),
        _ => Err(format!("{command} takes DX DY")),
    };
    let with_offset = |words: &[&str]| match words {
        [name, dx, dy] => Ok((name.to_string(), offset(&[dx, dy])?)),
        _ => Err(format!("{command} takes SEL DX DY")),
    };
    Ok(match command {
        "window" if first => {
            let Point { x, y } = offset(&words)?;
            Step::Window(size(x, y))
        }
        "window" => return Err("window must be the first command".into()),
        "open" => Step::Open(selector(&words)?),
        "folder" if words.is_empty() => Step::Folder,
        "folder" => return Err("folder takes nothing".into()),
        "click" if words.len() > 1 => {
            let (name, by) = with_offset(&words)?;
            Step::Click(name, by)
        }
        "click" => Step::Click(selector(&words)?, Point::default()),
        "rightclick" => Step::RightClick(selector(&words)?),
        "select" => Step::Select(selector(&words)?),
        "hover" => Step::Hover(selector(&words)?),
        "press" => Step::Press(selector(&words)?),
        "move" => Step::Move(offset(&words)?),
        "release" if words.is_empty() => Step::Release,
        "release" => return Err("release takes nothing".into()),
        "drag" => {
            let (name, by) = with_offset(&words)?;
            Step::Drag(name, by)
        }
        "scroll" => {
            let (name, by) = with_offset(&words)?;
            Step::Scroll(name, by)
        }
        "keys" if !words.is_empty() => Step::Keys(words.join(" ")),
        "keys" => return Err("keys takes keystrokes".into()),
        "import-lut" => Step::ImportLut(selector(&words)?),
        "install-plugin" => Step::InstallPlugin(selector(&words)?),
        "agent" if !words.is_empty() => Step::Agent(words.join(" ")),
        "agent" => return Err("agent takes a message".into()),
        "shot" => {
            let name = selector(&words)?;
            let plain = |c: char| c.is_ascii_alphanumeric() || c == '-' || c == '_';
            if !name.chars().all(plain) {
                return Err(format!("`{name}` should be letters, digits, - and _"));
            }
            Step::Shot(name)
        }
        other => return Err(format!("unknown command `{other}`")),
    })
}

/// Runs steps against one window and tracks the pointer between them.
struct Driver {
    harness: Harness,
    output: PathBuf,
    /// The pointer, and whether the left button is held.
    pointer: Point<Pixels>,
    pressed: bool,
    /// The scratch folder with the photos, once a step needed it.
    folder: Option<PathBuf>,
}

impl Driver {
    fn new(window: Size<Pixels>) -> Self {
        let output = std::env::var_os("ROHDITOR_SHOTS")
            .map(PathBuf::from)
            .unwrap_or_else(|| std::env::temp_dir().join("rohditor-desktop-shots"));
        std::fs::create_dir_all(&output).expect("the output folder");
        Self {
            // A real model shows the neural demosaic.
            harness: if std::env::var_os("ROHDITOR_NEURAL_MODEL").is_some() {
                Harness::with_neural_model(window)
            } else {
                Harness::sized(window)
            },
            output,
            pointer: point(px(0.0), px(0.0)),
            pressed: false,
            folder: None,
        }
    }

    fn target(&mut self, name: &str) -> Result<Point<Pixels>, String> {
        self.harness
            .lookup(name)
            .map(|bounds| bounds.center())
            .ok_or_else(|| {
                format!("{name} is not shown; `shot` lists what is (the .txt next to the png)")
            })
    }

    fn move_pointer(&mut self, to: Point<Pixels>) {
        if self.pressed {
            self.harness.drag_to(to);
        } else {
            self.harness.hover(to);
        }
        self.pointer = to;
    }

    fn release(&mut self) {
        self.harness.release(self.pointer);
        self.pressed = false;
    }

    fn folder(&mut self) -> Result<PathBuf, String> {
        if self.folder.is_none() {
            let folder = if let Some(photos) = std::env::var_os("ROHDITOR_PHOTOS") {
                scratch_copy(Path::new(&photos))
            } else {
                let (photo, _) = scratch_photos("script")
                    .ok_or("neither ROHDITOR_RAW nor ROHDITOR_PHOTOS is set")?;
                photo.parent().expect("the scratch folder").to_owned()
            };
            self.folder = Some(folder);
        }
        Ok(self.folder.clone().expect("made above"))
    }

    fn open(&mut self, name: &str) -> Result<(), String> {
        let path = self.folder()?.join(name);
        if !path.is_file() {
            return Err(format!("there is no photo `{name}`"));
        }
        self.harness.open(path);
        Ok(())
    }

    fn run(&mut self, step: &Step) -> Result<(), String> {
        match step {
            // Only matters before the window opens.
            Step::Window(_) => {}
            Step::Open(name) => self.open(name)?,
            Step::Folder => {
                let folder = self.folder()?;
                self.harness.open_folder(&folder);
            }
            Step::Click(name, by) => {
                let position = self.target(name)? + *by;
                self.move_pointer(position);
                self.harness.press(position, 1);
                self.harness.release(position);
            }
            Step::RightClick(name) => {
                let position = self.target(name)?;
                self.move_pointer(position);
                self.harness.right_click(name);
            }
            Step::Select(name) => {
                self.target(name)?;
                self.harness.click_secondary(name);
            }
            Step::Hover(name) => {
                let position = self.target(name)?;
                self.move_pointer(position);
            }
            Step::Drag(name, by) => {
                let start = self.target(name)?;
                self.move_pointer(start);
                self.harness.press(start, 1);
                self.pressed = true;
                // Gradually, as a hand would, so that handlers see intermediate positions.
                for part in 1..=4 {
                    self.move_pointer(start + *by * (part as f32 / 4.0));
                }
                self.release();
            }
            Step::Press(name) => {
                let position = self.target(name)?;
                self.move_pointer(position);
                self.harness.press(position, 1);
                self.pressed = true;
            }
            Step::Move(by) => self.move_pointer(self.pointer + *by),
            Step::Release => self.release(),
            Step::Scroll(name, by) => {
                let position = self.target(name)?;
                self.move_pointer(position);
                self.harness.scroll(position, *by);
            }
            Step::Keys(keys) => self.harness.keys(keys),
            Step::ImportLut(name) => {
                let file = self.folder()?.join(name);
                luts::import(&mut self.harness, vec![file]);
            }
            Step::InstallPlugin(name) => self.install_plugin(name)?,
            Step::Agent(message) => {
                self.harness.use_fake_agent();
                self.harness.ask_fake_agent(message);
            }
            Step::Shot(name) => self.shot(name),
        }
        self.harness.draw();
        Ok(())
    }

    /// As the Install… button of Settings does, with the file chosen and its review accepted.
    fn install_plugin(&mut self, name: &str) -> Result<(), String> {
        let archive = self.folder()?.join(name);
        self.harness
            .with_session(|session, cx| session.stage_plugin(archive, None, cx));
        self.harness.wait_until("the plugin's review", |session| {
            session.plugin_review().is_some() || !session.plugin_operation_active()
        });
        self.harness
            .with_session(|session, cx| session.accept_staged_plugin(cx));
        self.harness.wait_until("the installed plugin", |session| {
            !session.plugin_operation_active()
        });
        // Why it was refused, or could not be installed.
        self.harness.with_session(|session, _| {
            session
                .settings_warning()
                .map_or(Ok(()), |problem| Err(problem.to_owned()))
        })
    }

    /// Wait until no photo in view shows a spinner instead of its thumbnail. A shot is still taken
    /// when one takes too long.
    fn wait_for_thumbnails(&mut self) {
        let deadline = Instant::now() + Duration::from_secs(20);
        let working = |(name, _): &(String, _)| name.starts_with("working:");
        while Instant::now() < deadline && self.harness.visible().iter().any(working) {
            let library = self.harness.library.clone();
            self.harness
                .cx
                .update(|cx| library.update(cx, Library::tick));
            self.harness.cx.run_until_parked();
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// A screenshot and the list of what is on it, once the preview has caught up.
    fn shot(&mut self, name: &str) {
        let photo_open = self
            .harness
            .with_session(|session, _| session.document().is_some());
        if photo_open {
            self.harness.wait_until("the edited preview", |session| {
                (settled(session) || crop_settled(session) || plugins_settled(session))
                    && before_shown(session)
                    && spots_placed(session)
                    && (session.candidate().is_none() || session.preview_settled())
            });
        }
        self.wait_for_thumbnails();
        let image = self.harness.screenshot();
        let png = self.output.join(format!("{name}.png"));
        image.save(&png).expect("screenshot is written");

        let mut list = String::new();
        for (selector, bounds) in self.harness.visible() {
            let (origin, size) = (bounds.origin, bounds.size);
            writeln!(
                list,
                "{selector} x={:.0} y={:.0} w={:.0} h={:.0}",
                origin.x.as_f32(),
                origin.y.as_f32(),
                size.width.as_f32(),
                size.height.as_f32(),
            )
            .expect("writing to a string");
        }
        std::fs::write(self.output.join(format!("{name}.txt")), list).expect("list is written");
        eprintln!("shot {}", png.display());
    }
}

/// [`settled`] for the Crop tool, which shows the whole photo: that has no histogram to wait for.
fn crop_settled(session: &Session) -> bool {
    session.crop_draft().is_some()
        && gpu_frame_shown(session)
        && session
            .document()
            .is_some_and(|document| document.preview.status.is_none())
}

/// [`settled`] for a photo with switched-on plugin adjustments, which the CPU renders.
fn plugins_settled(session: &Session) -> bool {
    session.document().is_some_and(|document| {
        let mut plugins = document.edits.recipe().plugins.iter();
        plugins.any(|edit| edit.enabled)
            && document.preview.status.is_none()
            && document.preview.histogram_revision == Some(document.edits.revision())
    })
}

/// No retouch spot is still waiting for its source.
fn spots_placed(session: &Session) -> bool {
    session
        .document()
        .is_none_or(|document| document.spots_being_placed().next().is_none())
}

/// The before is on screen, if the photo is being compared.
fn before_shown(session: &Session) -> bool {
    session.before_baseline().is_none() || session.before_display().is_some()
}

/// A scratch folder called "Photos" with a copy of every file in `photos`.
fn scratch_copy(photos: &Path) -> PathBuf {
    let folder = std::env::temp_dir().join("rohditor-desktop-script/Photos");
    drop(std::fs::remove_dir_all(&folder));
    std::fs::create_dir_all(&folder).expect("scratch folder");
    for entry in std::fs::read_dir(photos).expect("ROHDITOR_PHOTOS is a folder") {
        let entry = entry.expect("a readable folder");
        if entry.path().is_file() {
            std::fs::copy(entry.path(), folder.join(entry.file_name())).expect("photo is copied");
        }
    }
    folder
}

#[test]
#[ignore = "requires a wgpu adapter, ROHDITOR_SCRIPT and ROHDITOR_RAW"]
fn run_the_script() {
    let Some(path) = std::env::var_os("ROHDITOR_SCRIPT") else {
        eprintln!("set ROHDITOR_SCRIPT to a script, see ui_tests/driver.rs");
        return;
    };
    let text = std::fs::read_to_string(&path).expect("the script is readable");
    let script = parse(&text).unwrap_or_else(|problem| panic!("{problem}"));
    let window = match script.first() {
        Some((_, Step::Window(window))) => *window,
        _ => WINDOW,
    };
    let mut driver = Driver::new(window);
    for (number, step) in &script {
        if let Err(problem) = driver.run(step) {
            driver.shot("error");
            panic!("line {number}: {problem}");
        }
    }
}

#[test]
fn scripts_parse() {
    let script = parse(
        "window 800 600\n# comment\n\nopen A.ARW  # trailing\ndrag adjustment:Exposure 100 -5\n\
         keys secondary-f m o i r e\nshot after-drag\n",
    )
    .expect("a valid script");
    let steps: Vec<_> = script.iter().map(|(line, _)| *line).collect();
    assert_eq!(steps, [1, 4, 5, 6, 7]);
    assert_eq!(script[0].1, Step::Window(size(px(800.0), px(600.0))));
    assert_eq!(
        script[2].1,
        Step::Drag("adjustment:Exposure".into(), point(px(100.0), px(-5.0)))
    );
    assert_eq!(script[3].1, Step::Keys("secondary-f m o i r e".into()));
}

#[test]
fn script_errors_name_the_line() {
    for (text, expected) in [
        ("open A.ARW\nclick", "line 2: click takes one selector"),
        ("zoom in", "line 1: unknown command `zoom`"),
        (
            "hover x\nwindow 1 1",
            "line 2: window must be the first command",
        ),
        ("drag a 1 x", "line 1: `x` is not a number"),
        (
            "shot ../x",
            "line 1: `../x` should be letters, digits, - and _",
        ),
    ] {
        assert_eq!(parse(text).expect_err("a parse error"), expected);
    }
}
