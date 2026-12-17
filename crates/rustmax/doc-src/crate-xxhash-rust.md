The XXH3 non-cryptographic hash function, with a stable output format.

- Crate [`::xxhash_rust`].
- [docs.rs](https://docs.rs/xxhash-rust)
- [crates.io](https://crates.io/crates/xxhash-rust)
- [GitHub](https://github.com/DoumanAsh/xxhash-rust)

---

`xxhash-rust` implements the [xxHash] family of hash functions.
Rustmax enables only the [`xxh3`] module,
the newest and fastest member of the family,
which produces 64-bit and 128-bit hashes.

Use XXH3 when a hash value leaves the program:
written to disk, sent over the network,
used as a cache key or content fingerprint,
or compared with hashes computed by another program.
The XXH3 output format has been frozen since xxHash 0.8.0,
and it is the same on every platform and in every language
with an xxHash implementation.
The hashers in [`ahash`] and [`rustc-hash`](crate::rustc_hash)
make no such guarantee:
their output can change between crate versions and platforms.

XXH3 is fast on both short and long inputs,
and its output is high quality,
but it is not a cryptographic hash.
It is not resistant to deliberate collisions,
so do not use it where an attacker chooses the input
and a collision matters.
Use [`blake3`] for that.

The one-shot functions are [`xxh3_64`] and [`xxh3_128`],
with seeded variants like [`xxh3_64_with_seed`].
For incremental hashing use [`Xxh3Default`],
or [`Xxh3`] for a seeded hasher.
Both implement [`Hasher`],
so they can also back a `HashMap` via [`Xxh3Builder`].

The stable output format applies to the bytes that are hashed.
Feeding values through the [`Hash`] trait is not stable,
because the standard `Hash` implementations write integers
in native byte order, write `usize` at native width,
and may change between Rust versions.
To produce hashes that are stable across platforms,
encode values to bytes explicitly, for example with `to_le_bytes`,
and hash those bytes.

## Examples

One-shot hashing.
The empty-input value is fixed by the xxHash specification:

```rust
use xxhash_rust::xxh3::{xxh3_64, xxh3_64_with_seed, xxh3_128};

assert_eq!(xxh3_64(b""), 0x2d06_8005_38d3_94c2);

let h64 = xxh3_64(b"hello world");
let h128 = xxh3_128(b"hello world");
assert_ne!(h64, xxh3_64_with_seed(b"hello world", 1));
assert_ne!(h128, 0);
```

Incremental hashing gives the same result as one-shot hashing.
Encode integers with an explicit byte order:

```rust
use xxhash_rust::xxh3::{xxh3_64, Xxh3Default};

let id: u32 = 7;
let name = "widget";

let mut hasher = Xxh3Default::new();
hasher.update(&id.to_le_bytes());
hasher.update(name.as_bytes());

let mut bytes = Vec::new();
bytes.extend_from_slice(&id.to_le_bytes());
bytes.extend_from_slice(name.as_bytes());

assert_eq!(hasher.digest(), xxh3_64(&bytes));
```

[xxHash]: https://xxhash.com
[`xxh3`]: crate::xxhash_rust::xxh3
[`xxh3_64`]: crate::xxhash_rust::xxh3::xxh3_64
[`xxh3_128`]: crate::xxhash_rust::xxh3::xxh3_128
[`xxh3_64_with_seed`]: crate::xxhash_rust::xxh3::xxh3_64_with_seed
[`Xxh3Default`]: crate::xxhash_rust::xxh3::Xxh3Default
[`Xxh3`]: crate::xxhash_rust::xxh3::Xxh3
[`Xxh3Builder`]: crate::xxhash_rust::xxh3::Xxh3Builder
[`Hasher`]: crate::std::hash::Hasher
[`Hash`]: crate::std::hash::Hash
[`ahash`]: crate::ahash
[`blake3`]: crate::blake3
