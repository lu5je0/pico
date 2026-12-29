{
  description = "pico Android build environment";

  inputs.nixpkgs.url = "github:NixOS/nixpkgs/nixos-26.11";

  outputs =
    { nixpkgs, ... }:
    let
      system = "x86_64-linux";
      pkgs = import nixpkgs {
        inherit system;
        config.allowUnfree = true;
      };
      androidEnv = pkgs.androidenv.override { licenseAccepted = true; };
      androidSdk = (androidEnv.composeAndroidPackages {
        platformVersions = [ "36" ];
        buildToolsVersions = [ "36.0.0" ];
        includeCmake = false;
      }).androidsdk;
      sdkPath = "${androidSdk}/libexec/android-sdk";
    in
    {
      devShells.${system}.default = pkgs.mkShell {
        packages = with pkgs; [
          jdk21
          python3
          cmake
          ninja
          binutils
          curl
          unzip
        ];

        BOOST_HEADERS = "${pkgs.boost.dev}/include";
        # Host build scripts and proc macros link with the shell's binutils.
        # Android targets use the NDK linker selected in the build scripts.
        CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_LINKER = pkgs.writeShellScript "pico-host-cc" ''
          exec ${pkgs.stdenv.cc}/bin/cc "$@" -fuse-ld=bfd
        '';
        JAVA_HOME = pkgs.jdk21.home;
        ANDROID_HOME = sdkPath;
        ANDROID_SDK_ROOT = sdkPath;
        RELAY_NIX_ANDROID_SDK = sdkPath;

        shellHook = ''
          export PATH="$ANDROID_HOME/platform-tools:$PATH"
        '';
      };
    };
}
