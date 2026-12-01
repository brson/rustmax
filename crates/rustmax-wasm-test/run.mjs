// Instantiate the module with no imports and check what each export returns.
import fs from 'node:fs';

const [path] = process.argv.slice(2);
const module = new WebAssembly.Module(fs.readFileSync(path));

const imports = WebAssembly.Module.imports(module);
if (imports.length > 0) {
    for (const i of imports) {
        console.error(`unexpected import: ${i.module}::${i.name}`);
    }
    process.exit(1);
}

const expected = {
    seeded_rng: 82,
    regex: 3,
    serde_json: 3,
    toml: 42,
    flate2: 1000,
    sha2: 0xba,
    rayon: 499500,
    ahash: 2,
};

const { exports } = new WebAssembly.Instance(module, {});
let failed = false;
for (const [name, want] of Object.entries(expected)) {
    const got = exports[name]();
    if (got !== want) {
        console.error(`${name}: expected ${want}, got ${got}`);
        failed = true;
    }
}
if (failed) {
    process.exit(1);
}
console.log(`${path}: no imports, ${Object.keys(expected).length} exports ok`);
