"""Materialize pinned NSH sources locally. Never edit Cargo's shared registry."""

from hashlib import sha256
from pathlib import Path
import io
import os
import tarfile
import urllib.request

ROOT = Path(__file__).resolve().parents[1]
SOURCES = {
    "nsh-platform-linux": "7bb86716ab993e9cfe562cfe9b3fcf135b80d16f7a0d7db8304ed9dda071d9b6",
    "nsh-platform-windows": "cc4854f4c7d23fa6d0633adafcb60abbeeb3c626470ae142f008a3dc2018c999",
    "nsh-base": "4f3ae811d476a63b86f9f72e9faeb79fb5142905aa56fc1a1226dc3cacb9225f",
    "nsh-platform-macos": "c227159a9ceec5acacb2e15b47e7dd87a8aa16650d73587be4f987dbaa2c8203",
}


def unpack(name, digest):
    archive = f"{name}-0.9.0.crate"
    cache = (
        Path(os.environ.get("CARGO_HOME", Path.home() / ".cargo")) / "registry/cache"
    )
    local = next(cache.glob("*/" + archive), None)
    data = (
        local.read_bytes()
        if local
        else urllib.request.urlopen(
            f"https://static.crates.io/crates/{name}/{archive}", timeout=60
        ).read()
    )
    if sha256(data).hexdigest() != digest:
        raise ValueError(archive)
    with tarfile.open(fileobj=io.BytesIO(data)) as tar:
        for entry in tar:
            if (
                not entry.isfile()
                or ".." in entry.name
                or not entry.name.startswith(name + "-0.9.0/")
            ):
                raise ValueError(entry.name)
            path = ROOT / ".upstream" / entry.name
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_bytes(tar.extractfile(entry).read())
    return ROOT / ".upstream" / (name + "-0.9.0")


def patch(path, edits):
    source = path.read_text(encoding="utf8")
    for old, new in edits.items():
        if old not in source:
            raise ValueError((path, old))
        source = source.replace(old, new)
    path.write_bytes(source.encode())


def prepare():
    trees = {name: unpack(name, digest) for name, digest in SOURCES.items()}
    base = trees["nsh-base"]
    patch(
        base / "Cargo.toml",
        {
            "dep:two-face": "dep:peer-nsh-syntax",
            'dependencies.two-face]\nversion = "0.4.5"\nfeatures = ["syntect-fancy"]': 'dependencies.peer-nsh-syntax]\npath = "../../syntax"',
        },
    )
    patch(
        base / "src/syntax.rs",
        {
            "two_face::syntax::extra_newlines": "peer_nsh_syntax::syntax::extra_newlines",
            "0x6e7781, 0x7d7a72": "0x525860, 0xa8b0b9",
            "0x8250df, 0xc4a7ff": "0x6639ba, 0xc9a4ff",
            "0x116329, 0x9fd68a": "0x0f6258, 0x9fd68a",
            "0x953800, 0xf5b27a": "0x8a4500, 0xf5b27a",
            "0x0550ae, 0x82b8ff": "0x0550ae, 0x8bc4ff",
            "0x7d4e00, 0xf0c674": "0x8a4500, 0xf5b27a",
            "0x0a7285, 0x6fd3d8": "0x8a4500, 0xf5b27a",
        },
    )
    code = "nsh_core::prelude::AdaptiveColor::rgb(0xf5f5f5, 0x1e2022)"
    secondary = "nsh_core::prelude::AdaptiveColor::rgb(0x525860, 0xa8b0b9)"
    patch(
        base / "src/diff/view.rs",
        {
            "0x16a34a, 0x4ade80": "0x156f39, 0x6cd490",
            "0xdc2626, 0xf87171": "0xb3261e, 0xf094a4",
            "ADDED.opacity(0.12)": "AdaptiveColor::rgb(0xe6f4e9, 0x2a3a30)",
            "DELETED.opacity(0.12)": "AdaptiveColor::rgb(0xfcebeb, 0x3d292c)",
            "color.opacity(0.3)": "color.opacity(0.035)",
            "theme().background": code,
            "theme().muted_foreground": secondary,
            "theme().foreground": "AdaptiveColor::rgb(0x282825, 0xf2f1ee)",
            "theme().muted)": code + ")",
        },
    )
    patch(
        base / "src/diff/files.rs",
        {
            "theme().secondary)": code + ")",
            "theme().muted_foreground": secondary,
            "theme().secondary_foreground": "nsh_core::prelude::AdaptiveColor::rgb(0x282825, 0xf2f1ee)",
        },
    )
    # CI-only native negative test. Browsers can suppress file: in JS before
    # the navigation delegate runs. Limit this stimulus to the disposable file.
    guard = 'if js == "/* stage0 local navigation */" && std::env::args().any(|v| v == "--lab")'
    fixture = """let url = std::env::var("NSH_TEST_FILE").expect("fixture");
                assert!(url.starts_with("file:///") && url.ends_with("/forbidden.html"));"""
    patch(
        trees["nsh-platform-linux"] / "src/native/web.rs",
        {
            "web.evaluate_javascript(&js,": guard
            + " { "
            + fixture
            + " web.load_uri(&url); return; } web.evaluate_javascript(&js,",
        },
    )
    patch(
        trees["nsh-platform-windows"] / "src/native/web.rs",
        {
            "Command::InjectJavaScript(js) => webview.ExecuteScript(&HSTRING::from(js), none),": "Command::InjectJavaScript(js) "
            + guard
            + " => { "
            + fixture
            + " webview.Navigate(&HSTRING::from(url)) },\n"
            "                Command::InjectJavaScript(js) => webview.ExecuteScript(&HSTRING::from(js), none),",
        },
    )
    # RichEdit is windowless. NSH emits CompositionChange only for nonempty
    # preedit text. Observe the actual guard in its WM_IME and VK_RETURN
    # paths, including empty preedit, without modifying editor state.
    # Read after process() consumes RichEdit's EN_ENDCOMPOSITION notes.
    dispatch = "if input.editor.borrow().is_some() {\n            process(surface, &view, &input);"
    enter = "_ if vk == VK_RETURN.0 => {"
    patch(
        trees["nsh-platform-windows"] / "src/text_input.rs",
        {
            dispatch: dispatch + """
            if std::env::args().any(|v| v == "--lab") {
                println!(r#"{{"imeDispatch":[{},{},{}]}}"#, hwnd.0 as usize, msg, input.is_composing());
            }""",
            enter: enter + """
            if std::env::args().any(|v| v == "--lab") {
                println!(r#"{{"imeReturn":[{},{}]}}"#, input.is_composing(), m.shift);
            }""",
        },
    )
    # NSH exits the process with its graphics thread parked to avoid
    # driver teardown under the loader lock. Join Core on the waiting
    # thread after the UI loop ends and before the same ExitProcess.
    patch(
        trees["nsh-platform-windows"] / "src/app.rs",
        {
            "pub fn run_app(source: AppSource, mut options: AppOptions)": "pub fn run_app(source: AppSource, mut options: AppOptions, shutdown: fn())",
            "std::process::exit(if succeeded": "shutdown(); std::process::exit(if succeeded",
        },
    )
    # The experiment only uses ephemeral views. Never create the persistent spare.
    patch(
        trees["nsh-platform-macos"] / "src/native.rs",
        {
            "if access.is_unrestricted() || !access.allows_webviews()": "const PREWARM: bool = false; if !PREWARM || access.is_unrestricted() || !access.allows_webviews()",
            'let _: () = msg_send![&web, setValue: &*no, forKey: &*NSString::from_str("drawsBackground")];': "drop(no);",
        },
    )


if __name__ == "__main__":
    prepare()
