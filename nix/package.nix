# The Meredian package. Buildable standalone (`nix build` in this repo, or
# `nix build .#meredian`) and consumed by the home-manager module through
# `pkgs.callPackage`, always from this flake's own source tree.
{
  lib,
  rustPlatform,
}:

rustPlatform.buildRustPackage {
  pname = "meredian";
  version = (lib.importTOML ../Cargo.toml).package.version;

  # The repository root minus build outputs. The filter matters when the
  # source arrives as a plain directory; under git+file:// inputs the store
  # path is already the tracked tree. `target/` alone is 20+ GB, so it is
  # excluded unconditionally.
  src = lib.cleanSourceWith {
    src = ../.;
    filter =
      path: _type:
      let
        base = baseNameOf (toString path);
      in
      !(builtins.elem base [
        ".devenv"
        ".git"
        "result"
        "target"
      ]);
  };

  # Cargo.lock is committed, so the lock-file route needs no cargoHash.
  cargoLock.lockFile = ../Cargo.lock;

  # The 1000+ test suite needs a live session in places and is run by CI
  # (`cargo test --workspace`) and on developer machines; the build sandbox
  # is neither, so the package does not run tests.
  doCheck = false;

  meta = {
    description = "Night-light daemon — warms screens via compositor colour-transform matrices";
    license = lib.licenses.gpl3Plus;
    mainProgram = "meredian";
    platforms = lib.platforms.linux;
  };
}
