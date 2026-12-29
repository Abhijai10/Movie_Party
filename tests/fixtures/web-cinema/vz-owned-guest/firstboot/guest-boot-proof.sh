#!/bin/sh
# Exact owned NoCloud fixture. Never accepts user input or a network URL.
set -eu
umask 077
export LC_ALL=C
if [ -c /dev/hvc0 ]; then
    exec 3>/dev/hvc0
elif [ -c /dev/ttyAMA0 ]; then
    exec 3>/dev/ttyAMA0
elif [ -c /dev/ttyS0 ]; then
    exec 3>/dev/ttyS0
else
    printf '%s\n' MPW4_OWNED_SERIAL_UNAVAILABLE
    exit 60
fi
emit() { printf '%s\n' "$1" >&3; }
fail() { emit "MPW4_BOOT_REFUSED $1"; exit 61; }
[ "$(id -u)" = 0 ] || fail fixture-authority
[ "$(uname -m)" = aarch64 ] || fail wrong-architecture
grep -qx 'ID=fedora' /etc/os-release || fail wrong-os
grep -Eq '^VERSION_ID=("45"|45)$' /etc/os-release || fail wrong-release
[ "$(getconf _NPROCESSORS_ONLN)" = 2 ] || fail cpu-bound
awk '/^MemTotal:/ {n++; ok=($2>=1048576 && $2<=2097152)} END{exit !(n==1 && ok)}' /proc/meminfo || fail memory-bound
[ "$(ls /sys/class/net)" = lo ] || fail unexpected-interface
awk 'NR>1 && $1!="lo" {exit 1}' /proc/net/route || fail ipv4-route
awk '$NF!="lo" {exit 1}' /proc/net/ipv6_route || fail ipv6-route
kernel=$(uname -r)
case "$kernel" in *[!a-zA-Z0-9._+-]*|"") fail kernel-identity;; esac
emit "MPW4_OS_BOOT_OK fedora45 aarch64 kernel=$kernel cpus=2 nic=lo"
[ "$(getenforce)" = Enforcing ] || fail stock-selinux
emit MPW4_STOCK_SELINUX_ENFORCING
[ "$(id -u mpfixture)" -ne 0 ] || fail nonroot-identity
[ "$(id -Gn mpfixture)" = mpfixture ] || fail unexpected-groups
locked=$(getent shadow mpfixture | cut -d : -f 2)
case "$locked" in '!'*|'*'*) :;; *) fail unlocked-fixture-account;; esac
[ "$(getent passwd mpfixture | cut -d : -f 7)" = /usr/sbin/nologin ] || fail fixture-login-shell
# No sysctl/policy or user privilege change. A genuine stock denial is a
# measured failure and is not bypassed.
if runuser -u mpfixture -- /usr/bin/unshare --user --map-root-user /usr/bin/true; then
    emit MPW4_NONROOT_USERNS_OK
else
    emit MPW4_NONROOT_USERNS_REFUSED
    exit 62
fi
result=$(runuser -u mpfixture -- /usr/bin/python3 /usr/local/libexec/mp-w4-owned-resource.py) || fail fixed-vsock-resource
[ "$result" = 'OWNED_RESOURCE_ONLY bytes=300 sha256=99ea542d2eaf5616bb11189a2767bd674fc8a08e7edf01efc4fb6349ac7458d0' ] || fail resource-receipt
emit "MPW4_OWNED_RESOURCE $result"
emit MPW4_BOOT_PROOF_COMPLETE
