# grid 0.18.0 (patched)

Copy of [grid 0.18.0](https://crates.io/crates/grid/0.18.0) (MIT, see `LICENSE`), used through
`[patch.crates-io]` in the workspace `Cargo.toml`.

It reaches SabiCode through GPUI's layout engine (`gpui` → `taffy =0.9.0` → `grid 0.18`); GPUI pins that
exact `taffy`, so the fixed `grid 1.0.1` cannot be used. This copy backports the fix for
[GHSA-38c5-483c-4qqp](https://github.com/advisories/GHSA-38c5-483c-4qqp) (integer overflow in
`Grid::expand_rows` and friends): `safe_add` / `safe_multiply` with checked arithmetic in `expand_rows`,
`expand_cols`, `push_row`, `push_col`, `insert_row` and `insert_col`, as in grid 1.0.1.
Remove it once GPUI moves to `taffy` 0.9.2+ (which depends on `grid` 1.x).
