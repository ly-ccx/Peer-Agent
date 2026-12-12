# Make the native syntax corpus optional in nsh-base

## Motivation

A host using DiffView may only need one grammar. Today the native highlight
feature selects two-face and initializes a process-wide SyntaxSet on first use.
This ties grammar provenance, startup cost and redistribution review to the UI
crate. Keep the existing default, and accept a host-built immutable set before
the first lookup.

## Proposed change against 0.9.0

In nsh-base/Cargo.toml move dep:two-face out of highlight. Add default-syntaxes
to default, and forward it in platform crates that currently enable highlight
with default-features disabled. Applications opting out across the entire
feature graph must check cargo tree -e features for accidental re-enablement.

```toml
highlight = ["dep:syntect"]
default-syntaxes = ["highlight", "dep:two-face"]
```

In the native highlight implementation in src/syntax.rs reuse the existing
SYNTAXES OnceLock. Re-export install_syntaxes in src/lib.rs for native builds
with highlight. No changes to the WASM async asset path.

```rust
pub fn install_syntaxes(set: SyntaxSet) -> Result<(), SyntaxSet> {
    SYNTAXES.set(set)
}

pub(crate) fn syntaxes() -> &'static SyntaxSet {
    SYNTAXES.get_or_init(|| {
        #[cfg(feature = "default-syntaxes")]
        { two_face::syntax::extra_newlines() }
        #[cfg(not(feature = "default-syntaxes"))]
        {
            let mut b = syntect::parsing::SyntaxSetBuilder::new();
            b.add_plain_text_syntax();
            b.build()
        }
    })
}
```

Call before starting any surface or prewarming a highlighter. Include plain
text and compile grammars for lines with trailing newlines. The first writer
wins. A late install returns the original value without invalidating caches.
Test in separate processes for defaults, opt-out plain fallback, injected Rust,
unknown extensions, duplicate installs and races with first highlight.

## Local reproduction

Run `python lab/prepare.py` before Cargo. It verifies the crates.io archive
nsh-base-0.9.0.crate against SHA-256
`4f3ae811d476a63b86f9f72e9faeb79fb5142905aa56fc1a1226dc3cacb9225f`.
The script also pins platform archive hashes and lists each replacement.
Cargo patches only the generated NSH trees inside this experiment. The local
implementation replaces one native initializer with peer-nsh-syntax, which
contains plain text plus the original small Rust grammar in syntax/src/rust.yaml.
It does not import two-face data, themes or grammar dumps. The SBOM records the
patch script digest. After adoption remove the syntax substitutions, install
the set before mounting, and separately retain or upstream the visual changes.
