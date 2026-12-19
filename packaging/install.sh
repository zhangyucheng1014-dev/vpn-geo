#!/usr/bin/env bash
set -Eeuo pipefail
umask 022

REPO="zhangyucheng1014-dev/vpn-geo"
DEFAULT_RELEASE_TAG=""
WORKDIR=""
NEW_FILES=()
MOVE_PAIRS=()
USER_SERVICE_STARTED=0

say() {
  printf 'vpn-geo installer: %s\n' "$*"
}

die() {
  printf 'vpn-geo installer: error: %s\n' "$*" >&2
  exit 1
}

require_command() {
  command -v "$1" >/dev/null 2>&1 || die "required command not found: $1"
}

cleanup() {
  local staged
  for staged in "${NEW_FILES[@]}"; do
    rm -f -- "$staged" 2>/dev/null || true
  done
  if [ -n "$WORKDIR" ]; then
    rm -rf -- "$WORKDIR"
  fi
}

trap cleanup EXIT

download() {
  local url="$1"
  local destination="$2"
  curl -fsSL --retry 3 --retry-delay 1 --connect-timeout 15 "$url" -o "$destination"
}

resolve_latest_tag() {
  local latest_url
  latest_url="$(
    curl -fsSIL --retry 3 --retry-delay 1 --connect-timeout 15 \
      -o /dev/null -w '%{url_effective}' \
      "https://github.com/${REPO}/releases/latest"
  )" || die "could not resolve the latest GitHub release"
  printf '%s\n' "${latest_url##*/}"
}

stage_file() {
  local source="$1"
  local destination="$2"
  local mode="$3"
  local staged="${destination}.vpn-geo-new.$$"
  install -d "$(dirname "$destination")"
  install -m "$mode" "$source" "$staged"
  NEW_FILES+=("$staged")
  MOVE_PAIRS+=("$staged" "$destination")
}

restart_active_user_service() {
  local login_user="${SUDO_USER:-}"
  local runtime_dir uid
  if [ -z "$login_user" ] || [ "$login_user" = "root" ]; then
    return 0
  fi
  uid="$(id -u "$login_user" 2>/dev/null)" || return 0
  runtime_dir="/run/user/${uid}"
  if [ ! -S "${runtime_dir}/bus" ] || [ ! -d "${runtime_dir}/systemd" ]; then
    return 0
  fi
  if ! command -v runuser >/dev/null 2>&1; then
    return 0
  fi
  runuser -u "$login_user" -- \
    env XDG_RUNTIME_DIR="$runtime_dir" \
    DBUS_SESSION_BUS_ADDRESS="unix:path=${runtime_dir}/bus" \
    systemctl --user daemon-reload >/dev/null 2>&1 || return 0
  if runuser -u "$login_user" -- \
    env XDG_RUNTIME_DIR="$runtime_dir" \
    DBUS_SESSION_BUS_ADDRESS="unix:path=${runtime_dir}/bus" \
    systemctl --user restart vpn-geo.service >/dev/null 2>&1; then
    USER_SERVICE_STARTED=1
  fi
}

import_sudo_proxy_env() {
  local parent="${PPID:-}"
  local environ entry key value
  if [ -z "${SUDO_USER:-}" ] || [ -z "$parent" ]; then
    return 0
  fi
  environ="/proc/${parent}/environ"
  if [ ! -r "$environ" ]; then
    return 0
  fi
  while IFS= read -r -d '' entry; do
    key="${entry%%=*}"
    case "$key" in
      HTTP_PROXY|HTTPS_PROXY|ALL_PROXY|NO_PROXY|http_proxy|https_proxy|all_proxy|no_proxy)
        ;;
      *)
        continue
        ;;
    esac
    value="${entry#*=}"
    if [ -z "${!key:-}" ] && [ -n "$value" ]; then
      export "${key}=${value}"
    fi
  done < "$environ"
}

main() {
  local destdir_value="${VPN_GEO_DESTDIR:-}"
  local destdir=""
  local staging=0
  local release_tag="${VPN_GEO_VERSION:-$DEFAULT_RELEASE_TAG}"
  local archive_arch machine
  local release_base archive_name archive_path checksum_path
  local unpack_dir archive_dir extracted
  local expected_hash expected_name actual_hash
  local entry reported_version staged destination

  if [ -n "$destdir_value" ] && [ "$destdir_value" != "/" ]; then
    destdir="${destdir_value%/}"
    staging=1
  fi

  if [ "$staging" -eq 0 ] && [ "${EUID:-$(id -u)}" -ne 0 ]; then
    die "run as root, for example: curl -fsSL <installer-url> | sudo bash"
  fi

  require_command curl
  require_command tar
  require_command gzip
  require_command sha256sum
  require_command install
  require_command mktemp
  require_command uname

  case "$(uname -s)" in
    Linux) ;;
    *) die "vpn-geo supports Linux only" ;;
  esac

  import_sudo_proxy_env

  machine="$(uname -m)"
  case "$machine" in
    x86_64|amd64) archive_arch="amd64" ;;
    aarch64|arm64) archive_arch="arm64" ;;
    armv7l|armv7|armhf) archive_arch="armv7" ;;
    *) die "unsupported CPU architecture: ${machine}" ;;
  esac

  if [ -z "$release_tag" ]; then
    say "resolving the latest release"
    release_tag="$(resolve_latest_tag)"
  fi
  if [[ "$release_tag" =~ ^[0-9] ]]; then
    release_tag="v${release_tag}"
  fi
  if [[ ! "$release_tag" =~ ^v[0-9]+\.[0-9]+\.[0-9]+([-.+][0-9A-Za-z.-]+)?$ ]]; then
    die "invalid release version: ${release_tag}"
  fi

  local version="${release_tag#v}"
  if [ -n "${VPN_GEO_RELEASE_BASE:-}" ]; then
    release_base="${VPN_GEO_RELEASE_BASE%/}"
  else
    release_base="https://github.com/${REPO}/releases/download/${release_tag}"
  fi
  archive_name="vpn-geo_${version}_linux_${archive_arch}.tar.gz"

  WORKDIR="$(mktemp -d "${TMPDIR:-/tmp}/vpn-geo-install.XXXXXX")"
  archive_path="${WORKDIR}/${archive_name}"
  checksum_path="${archive_path}.sha256"

  say "downloading vpn-geo ${version} for linux/${archive_arch}"
  download "${release_base}/${archive_name}" "$archive_path" \
    || die "failed to download ${archive_name}"
  download "${release_base}/${archive_name}.sha256" "$checksum_path" \
    || die "failed to download checksum for ${archive_name}"

  if ! read -r expected_hash expected_name < "$checksum_path"; then
    die "checksum file is empty"
  fi
  expected_name="${expected_name#\*}"
  if [[ ! "$expected_hash" =~ ^[0-9a-fA-F]{64}$ ]]; then
    die "checksum file has an invalid SHA-256 value"
  fi
  if [ -n "$expected_name" ] && [ "$expected_name" != "$archive_name" ]; then
    die "checksum file refers to an unexpected archive: ${expected_name}"
  fi
  actual_hash="$(sha256sum "$archive_path")"
  actual_hash="${actual_hash%% *}"
  if [ "${actual_hash,,}" != "${expected_hash,,}" ]; then
    die "SHA-256 verification failed for ${archive_name}"
  fi
  say "SHA-256 verified"

  unpack_dir="${WORKDIR}/unpack"
  mkdir -p "$unpack_dir"
  while IFS= read -r entry; do
    case "$entry" in
      /*|..|../*|*/../*|*/..)
        die "refusing unsafe archive path: ${entry}"
        ;;
    esac
  done < <(tar -tzf "$archive_path")
  tar -xzf "$archive_path" --no-same-owner -C "$unpack_dir"

  archive_dir="${unpack_dir}/vpn-geo_${version}_linux_${archive_arch}"
  extracted="${archive_dir}"
  [ -x "${extracted}/vpn-geo" ] || die "archive does not contain the vpn-geo binary"
  for entry in \
    vpn-geo.service \
    vpn-geo-helper.service \
    vpn-geo.tmpfiles \
    config.toml.example \
    README.md \
    LICENSE; do
    [ -f "${extracted}/${entry}" ] || die "archive is missing ${entry}"
  done

  if ! IFS= read -r reported_version < <("${extracted}/vpn-geo" --version); then
    die "could not execute the downloaded vpn-geo binary on this system"
  fi
  if [ "$reported_version" != "vpn-geo ${version}" ]; then
    die "downloaded binary reported '${reported_version}', expected 'vpn-geo ${version}'"
  fi

  stage_file "${extracted}/vpn-geo" "${destdir}/usr/bin/vpn-geo" 0755
  stage_file "${extracted}/vpn-geo-helper.service" \
    "${destdir}/usr/lib/systemd/system/vpn-geo-helper.service" 0644
  stage_file "${extracted}/vpn-geo.service" \
    "${destdir}/usr/lib/systemd/user/vpn-geo.service" 0644
  stage_file "${extracted}/vpn-geo.tmpfiles" \
    "${destdir}/usr/lib/tmpfiles.d/vpn-geo.conf" 0644
  stage_file "${extracted}/config.toml.example" \
    "${destdir}/usr/share/doc/vpn-geo/config.toml" 0644
  stage_file "${extracted}/README.md" \
    "${destdir}/usr/share/doc/vpn-geo/README.md" 0644
  stage_file "${extracted}/LICENSE" \
    "${destdir}/usr/share/doc/vpn-geo/LICENSE" 0644

  for ((i = 0; i < ${#MOVE_PAIRS[@]}; i += 2)); do
    staged="${MOVE_PAIRS[$i]}"
    destination="${MOVE_PAIRS[$((i + 1))]}"
    mv -f -- "$staged" "$destination"
  done

  say "installed vpn-geo ${version} to ${destdir}/usr/bin/vpn-geo"

  if [ "$staging" -eq 1 ]; then
    say "staged install under ${destdir}; systemd activation skipped"
    return 0
  fi

  if [ -d /run/systemd/system ] && command -v systemctl >/dev/null 2>&1; then
    systemctl daemon-reload
    systemctl --global enable vpn-geo.service >/dev/null
    systemctl enable vpn-geo-helper.service >/dev/null
    systemctl restart vpn-geo-helper.service
    if command -v systemd-tmpfiles >/dev/null 2>&1; then
      systemd-tmpfiles --create /usr/lib/tmpfiles.d/vpn-geo.conf >/dev/null 2>&1 || true
    fi
    restart_active_user_service
    if [ "$USER_SERVICE_STARTED" -eq 1 ]; then
      say "system helper and user daemon are active; run 'vpn-geo status' to inspect"
    else
      say "system helper is active; user daemon is enabled for desktop login"
      say "to start it in the current session: systemctl --user restart vpn-geo.service"
    fi
  else
    say "systemd is not running; files were installed without service activation"
  fi
}

main "$@"
