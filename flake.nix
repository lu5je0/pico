{
  description = "pico desktop";
  inputs.nixpkgs.url = "https://channels.nixos.org/nixos-26.11/nixexprs.tar.zst";
  outputs = { nixpkgs, ... }: {
    packages = nixpkgs.lib.genAttrs [ "x86_64-linux" "aarch64-darwin" ] (
      system:
      let
        pkgs = nixpkgs.legacyPackages.${system};
        pico = pkgs.callPackage ./desktop/package.nix { };
      in
      {
        inherit pico;
        default = pico;
        pico-crates = pico.cargoArtifacts.vendor;
        pico-deps = pico.cargoArtifacts;
      }
    );
  };
}
