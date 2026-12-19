dev:
  cargo build

clippy: 
  cargo clippy --workspace -- -Dwarnings

test:
  cargo-nextest nextest run --workspace

wtest:
  watchexec -e rs cargo-nextest nextest run --workspace

check:
  cargo check

fmt:
  cargo fmt

doc:
  typos
  cargo doc --no-deps --workspace

nix:
  nix flake check

jdk:
  cargo run --release -- ast-check-jdk

audit:
  cargo audit fix
  cd ./editor/vscode && pnpm audit --fix
  cd ./editor/vscode && pnpm install
  cd ./editor/vscode && pnpm audit
  cd ./editor/vscode/client && npm audit fix
  cd ./editor/vscode/client && npm audit

precommit: fmt check test clippy doc dev nix check-jdk 

p: precommit

tc:
  cargo-nextest nextest run --workspace -- --skip integration
  cargo build

check-jdk:
  cargo run --release -- ast-check-jdk

fuzz:
  nix develop .#fuzz --command bash -c "./fuzz/fuzz.sh"
  
