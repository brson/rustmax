//! A `wasm32-unknown-unknown` module built with `rmx-profile-portable`.
//!
//! `run.mjs` instantiates it with no imports, which fails if anything in the
//! profile has pulled in `wasm-bindgen`, then calls each export and checks
//! its result.

use rmx::prelude::*;

#[unsafe(no_mangle)]
pub extern "C" fn seeded_rng() -> u32 {
    use rmx::rand::SeedableRng;
    rmx::rand::rngs::StdRng::seed_from_u64(1).random_range(0..100)
}

#[unsafe(no_mangle)]
pub extern "C" fn regex() -> u32 {
    let re = rmx::regex::Regex::new(r"\d+").unwrap();
    re.find_iter("a1 b22 c333").count() as u32
}

#[unsafe(no_mangle)]
pub extern "C" fn serde_json() -> u32 {
    let v: rmx::serde_json::Value = rmx::serde_json::from_str(r#"{"a": [1, 2, 3]}"#).unwrap();
    v["a"].as_array().unwrap().len() as u32
}

#[unsafe(no_mangle)]
pub extern "C" fn toml() -> u32 {
    let v: rmx::toml::Table = rmx::toml::from_str("a = 42").unwrap();
    v["a"].as_integer().unwrap() as u32
}

#[unsafe(no_mangle)]
pub extern "C" fn flate2() -> u32 {
    use std::io::{Read, Write};
    let mut enc = rmx::flate2::write::GzEncoder::new(Vec::new(), Default::default());
    enc.write_all(&[7; 1000]).unwrap();
    let gz = enc.finish().unwrap();
    let mut out = Vec::new();
    rmx::flate2::read::GzDecoder::new(&gz[..]).read_to_end(&mut out).unwrap();
    out.len() as u32
}

#[unsafe(no_mangle)]
pub extern "C" fn sha2() -> u32 {
    use rmx::sha2::Digest;
    rmx::sha2::Sha256::digest(b"abc")[0] as u32
}

#[unsafe(no_mangle)]
pub extern "C" fn rayon() -> u32 {
    use rmx::rayon::prelude::*;
    (0..1000u32).into_par_iter().sum()
}

#[unsafe(no_mangle)]
pub extern "C" fn ahash() -> u32 {
    let mut map = rmx::ahash::AHashMap::new();
    map.insert(1, 2);
    map[&1]
}
