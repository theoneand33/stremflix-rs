# SQLite models

Run from this directory. Each trial opens a fresh in-memory database through the Rust example. The suite exits with status 1 while any finding reproduces.

```sh
bun install --frozen-lockfile
bun run test:tear --seed 42
```

Replay the original two-step cases after the build above.

```sh
bun run tear test db.tear.ts --test local-backup --replay tpbt1_VFBCVAEBKF0RD4F5daICAAACAAAAAAABAgAAAADcBCzZ --twice
bun run tear test db.tear.ts --test progress-import --replay tpbt1_VFBCVAEBF5wjsGWDy3sCAAACAAAAAAABAgAAAABX_waz --twice
bun run tear test db.tear.ts --test list-names --replay tpbt1_VFBCVAEBKF0RD4F5daICAAADAAAAAAABAwAAAADVZJdF --twice
```
