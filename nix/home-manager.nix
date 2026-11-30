self:
{
  config,
  lib,
  pkgs,
  ...
}:
let
  cfg = config.programs.blazefast;
  json = pkgs.formats.json { };
  # paths.rs: ProjectDirs::from("io.github", "siddnikh", "blazefast").
  configDir =
    if pkgs.stdenv.hostPlatform.isDarwin then
      "${config.home.homeDirectory}/Library/Application Support/io.github.siddnikh.blazefast"
    else
      "${config.xdg.configHome}/blazefast";
  declared = json.generate "blazefast-settings.json" cfg.settings;
  jq = lib.getExe pkgs.jq;
  readSecret = key: path: ''
    if [[ -r ${lib.escapeShellArg path} ]]; then
      blazefastSecrets+=(--rawfile ${lib.escapeShellArg key} ${lib.escapeShellArg path})
    else
      warnEcho ${lib.escapeShellArg "BlazeFast: cannot read ${path}, keeping the current ${key}"}
    fi
  '';
in
{
  options.programs.blazefast = {
    enable = lib.mkEnableOption "BlazeFast, a native WhatsApp client";

    package = lib.mkOption {
      type = lib.types.package;
      default = self.packages.${pkgs.stdenv.hostPlatform.system}.default;
      defaultText = lib.literalExpression "blazefast.packages.\${pkgs.stdenv.hostPlatform.system}.default";
      description = "The BlazeFast package to install.";
    };

    settings = lib.mkOption {
      type = lib.types.attrsOf json.type;
      default = { };
      example = lib.literalExpression ''
        {
          check_for_updates = false;
          message_sound = "none";
          theme = "dark";
        }
      '';
      description = ''
        Keys merged into BlazeFast's `settings.json` on every activation. Keys
        left out keep whatever the app last saved, so window geometry, recent
        emoji and the lock verifiers survive. A key declared here is reset on
        the next activation if it is changed in the app. Per-account preferences
        such as read receipts live in each account's own file and cannot be
        declared here. Restart BlazeFast after
        activation: it reads the file at start, and its next save writes back
        the values it holds in memory.

        Values are copied to the Nix store, which every local user can read.
        Give secrets, such as proxy credentials or `giphy_key`, through
        {option}`programs.blazefast.secretFiles` instead.
      '';
    };

    secretFiles = lib.mkOption {
      type = lib.types.attrsOf lib.types.str;
      default = { };
      example = lib.literalExpression ''
        {
          proxy = config.sops.secrets.blazefast-proxy.path;
        }
      '';
      description = ''
        Keys of `settings.json` whose string values are read at activation from
        these files, for example secrets decrypted by sops-nix or agenix, so
        they never enter the Nix store. Give each path as a string: a Nix path
        literal would be copied to the store. A trailing newline is dropped. A
        file that cannot be read leaves that key as it is, with a warning; a
        secret manager that decrypts after activation fills it on the next
        activation.
      '';
    };
  };

  config = lib.mkIf cfg.enable {
    assertions = [
      {
        assertion = builtins.all (key: !(cfg.settings ? ${key})) (builtins.attrNames cfg.secretFiles);
        message = "programs.blazefast: a key cannot be in both settings and secretFiles.";
      }
    ];

    home.packages = [ cfg.package ];

    # settings.json cannot be a store symlink: the app replaces it whole on
    # every change and keeps its own state in it.
    home.activation.blazefastSettings = lib.mkIf (cfg.settings != { } || cfg.secretFiles != { }) (
      lib.hm.dag.entryAfter [ "writeBoundary" ] ''
        blazefastDir=${lib.escapeShellArg configDir}
        blazefastFile="$blazefastDir/settings.json"
        run mkdir -p -m 700 "$blazefastDir"
        if [[ ! -e "$blazefastFile" ]]; then
          # A file without a version is migrated as one from older releases,
          # which would replace an explicit beige or black wallpaper.
          blazefastBase='{"version":1}'
        elif blazefastBase=$(${jq} -ce objects "$blazefastFile" 2>/dev/null); then
          :
        else
          warnEcho "BlazeFast: $blazefastFile is not a JSON object, leaving it unchanged"
          blazefastBase=
        fi
        if [[ -z "$blazefastBase" ]]; then
          :
        elif [[ -v DRY_RUN ]]; then
          echo "Would merge ${declared} into $blazefastFile"
        else
          blazefastSecrets=()
          ${lib.concatStrings (lib.mapAttrsToList readSecret cfg.secretFiles)}
          blazefastTmp=$(mktemp "$blazefastDir/.settings.json.XXXXXX")
          ${jq} --slurpfile __blazefastDeclared ${declared} "''${blazefastSecrets[@]}" \
            '. * $__blazefastDeclared[0] * ($ARGS.named | del(.__blazefastDeclared) | map_values(rtrimstr("\n")))' \
            <<< "$blazefastBase" > "$blazefastTmp"
          chmod 600 "$blazefastTmp"
          mv "$blazefastTmp" "$blazefastFile"
        fi
        unset blazefastDir blazefastFile blazefastBase blazefastSecrets blazefastTmp
      ''
    );
  };
}
