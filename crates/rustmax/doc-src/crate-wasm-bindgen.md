Interoperation between WebAssembly modules and JavaScript.

- Crate [`::wasm_bindgen`].
- [docs.rs](https://docs.rs/wasm-bindgen)
- [crates.io](https://crates.io/crates/wasm-bindgen)
- [GitHub](https://github.com/wasm-bindgen/wasm-bindgen)

---

`wasm_bindgen` lets Rust compiled for `wasm32-unknown-unknown`
call JavaScript and be called by it.
The `#[wasm_bindgen]` attribute
on an `extern "C"` block imports JavaScript functions and types;
on a Rust function, struct or `impl` it exports them.
[`JsValue`] is an owned handle to any JavaScript value,
and [`JsCast`] converts between typed handles.

Bindings for the JavaScript builtins are in [`js_sys`](crate::js_sys),
and [`wasm_bindgen_futures`](crate::wasm_bindgen_futures)
connects Rust futures to JavaScript promises.

The attribute does not generate the JavaScript side itself.
It records what each import and export needs in the `.wasm` file,
and the `wasm-bindgen` command-line tool
reads that from the compiled module
and writes the JavaScript glue that loads it.
The tool's version must exactly match the version of this crate
in the project's `Cargo.lock`.
`rustmax install-tool wasm-bindgen` installs the latest version,
which is what `cargo update` selects;
to use an older one, run `cargo install wasm-bindgen-cli --version`
with the version from the lockfile.
Tools like `wasm-pack` and `trunk` run it as part of their builds.

This crate is part of `rmx-profile-web`,
which also enables the JavaScript backends
for `rand`, `chrono` and `jiff`.

## Using the attribute through `rmx`

The code the attribute generates names `::wasm_bindgen` absolutely,
which only resolves when `wasm-bindgen` is a direct dependency.
Through the `rmx` re-export,
pass the path with the `wasm_bindgen` argument on each top-level use.
The `js_sys` and `wasm_bindgen_futures` arguments do the same
for those crates, where the generated code needs them.

## Example

```rust
# use rustmax as rmx;
use rmx::wasm_bindgen::prelude::*;

#[wasm_bindgen(wasm_bindgen = rmx::wasm_bindgen)]
extern "C" {
    #[wasm_bindgen(js_namespace = console)]
    fn log(s: &str);
}

#[wasm_bindgen(wasm_bindgen = rmx::wasm_bindgen)]
pub fn greet(name: &str) -> String {
    let greeting = format!("Hello, {name}!");
    if cfg!(target_family = "wasm") {
        log(&greeting);
    }
    greeting
}

assert_eq!(greet("wasm"), "Hello, wasm!");
```

Imported JavaScript functions panic when called on targets other than wasm,
which is why the example only calls `log` there.

[`JsValue`]: crate::wasm_bindgen::JsValue
[`JsCast`]: crate::wasm_bindgen::JsCast
