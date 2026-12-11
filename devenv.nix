{
  pkgs,
  lib,
  config,
  inputs,
  ...
}: {
  _module.args.secretspec = lib.mkForce null;

  languages = {
    rust = {
      enable = true;
      channel = "stable";
      components = [
        "rustc"
        "cargo"
        "clippy"
        "rustfmt"
        "rust-analyzer"
        "rust-src"
        "rust-std"
      ];
    };
  };

  packages = with pkgs; [
    openssl
    pkg-config
  ];

  dotenv.enable = true;
}
