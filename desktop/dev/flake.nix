{
  description = "PawSSH Desktop build environment";
  inputs.nixpkgs.url = "https://channels.nixos.org/nixos-26.11/nixexprs.tar.zst";
  outputs = { nixpkgs, ... }:
    let
      systems = [ "x86_64-linux" "aarch64-linux" ];
      shell = system:
        let
          pkgs = nixpkgs.legacyPackages.${system};
          libs = with pkgs; [ fontconfig freetype libxkbcommon libxcb vulkan-loader wayland ];
        in {
          default = pkgs.mkShell {
            nativeBuildInputs = with pkgs; [ cargo rustc pkg-config rustfmt libsecret ];
            buildInputs = libs;
            LD_LIBRARY_PATH = pkgs.lib.makeLibraryPath libs;
            PAWSSH_RUNPATH = pkgs.lib.makeLibraryPath [ pkgs.vulkan-loader pkgs.wayland ];
            PAWSSH_KEYRING = "${pkgs.lib.getExe' pkgs.libsecret "secret-tool"}";
          };
        };
    in { devShells = nixpkgs.lib.genAttrs systems shell; };
}
