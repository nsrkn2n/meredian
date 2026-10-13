{
  description = "Meredian — a night-light daemon that warms screens through compositor colour-transform matrices";

  inputs.nixpkgs.url = "github:NixOS/nixpkgs/nixpkgs-unstable";

  outputs =
    { self, nixpkgs }:
    let
      systems = [
        "x86_64-linux"
        "aarch64-linux"
      ];
      forAllSystems = f: nixpkgs.lib.genAttrs systems (system: f (import nixpkgs { inherit system; }));
    in
    {
      packages = forAllSystems (pkgs: {
        default = pkgs.callPackage ./nix/package.nix { };
        meredian = pkgs.callPackage ./nix/package.nix { };
      });

      # Import as `inputs.meredian.homeModules.default` in a home-manager
      # configuration; `services.meredian.enable = true;` is the whole setup.
      homeModules.default = import ./nix/home-manager.nix;

      overlays.default = final: _prev: {
        meredian = final.callPackage ./nix/package.nix { };
      };
    };
}
