"""Addresses a viewer can open: the local network, plus Tailscale and NetBird.

The streaming engines listen on every interface (MPEG-TS and WHEP on TCP
VIEWER_PORT, WebRTC media on one UDP port), so a VPN address works as soon as
the browser uses it. This module only finds those addresses for the QAM.
"""

from __future__ import annotations

import fcntl
import json
import os
import shutil
import socket
import struct
import subprocess
import time
from collections.abc import Callable

SIOCGIFADDR = 0x8915

# Interface name prefix → label, in display order after the local network.
# Tailscale names its interface tailscale0; NetBird uses wt0 by default.
VPN_INTERFACES = (("tailscale", "Tailscale"), ("wt", "NetBird"))

# Where the CLIs live when they are not on Decky's PATH (it runs as root).
CLI_PATHS = {
    "tailscale": ("/usr/bin/tailscale", "/usr/local/bin/tailscale", "/opt/tailscale/tailscale"),
    "netbird": ("/usr/bin/netbird", "/usr/local/bin/netbird", "/opt/netbird/netbird"),
}
CLI_TIMEOUT_S = 2
NAME_CACHE_S = 60


def interface_ipv4(name: str) -> str | None:
    """The interface's IPv4 address, or None (down, no address, gone)."""
    try:
        with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as s:
            packed = fcntl.ioctl(s.fileno(), SIOCGIFADDR, struct.pack("256s", name[:15].encode()))
        return socket.inet_ntoa(packed[20:24])
    except OSError:
        return None


def interfaces() -> list[tuple[str, str]]:
    """(name, IPv4) of every interface that has an IPv4 address."""
    found = []
    for _, name in socket.if_nameindex():
        ip = interface_ipv4(name)
        if ip:
            found.append((name, ip))
    return found


def vpn_label(name: str) -> str | None:
    for prefix, label in VPN_INTERFACES:
        if name.startswith(prefix):
            return label
    return None


def _cli(tool: str) -> str | None:
    return shutil.which(tool) or next(
        (p for p in CLI_PATHS[tool] if os.access(p, os.X_OK)), None)


def _status_json(tool: str) -> dict | None:
    cli = _cli(tool)
    if not cli:
        return None
    try:
        out = subprocess.run([cli, "status", "--json"], capture_output=True, text=True,
                             timeout=CLI_TIMEOUT_S, check=True).stdout
        data = json.loads(out)
    except (OSError, subprocess.SubprocessError, ValueError):
        return None
    return data if isinstance(data, dict) else None


def tailscale_name(status: dict | None) -> str | None:
    """MagicDNS name of this device, from `tailscale status --json`."""
    self_ = (status or {}).get("Self")
    name = self_.get("DNSName") if isinstance(self_, dict) else None
    return name.rstrip(".") or None if isinstance(name, str) else None


def netbird_name(status: dict | None) -> str | None:
    """NetBird DNS name of this device, from `netbird status --json`."""
    name = (status or {}).get("fqdn")
    return name.rstrip(".") or None if isinstance(name, str) else None


def vpn_names() -> dict[str, str]:
    """label → DNS name, for the VPNs whose CLI answers."""
    names = {}
    if name := tailscale_name(_status_json("tailscale")):
        names["Tailscale"] = name
    if name := netbird_name(_status_json("netbird")):
        names["NetBird"] = name
    return names


class NameCache:
    """vpn_names() runs two CLIs; the QAM polls status every few seconds."""

    def __init__(self, fetch: Callable[[], dict[str, str]], ttl: float = NAME_CACHE_S) -> None:
        self.fetch, self.ttl = fetch, ttl
        self.value: dict[str, str] = {}
        self.at = float("-inf")

    def get(self) -> dict[str, str]:
        if time.monotonic() - self.at > self.ttl:
            self.value, self.at = self.fetch(), time.monotonic()
        return self.value


_names = NameCache(vpn_names)


def viewer_addresses(port: int, lan_ip: str,
                     ifaces: list[tuple[str, str]] | None = None,
                     names: dict[str, str] | None = None) -> list[dict[str, str]]:
    """Every URL a viewer can open: local network first, then Tailscale, NetBird.

    `lan_ip` is the address of the default route (config.local_ip()). Each
    entry has a label, a url by IP, and a name_url by DNS name ("" if unknown).
    """
    ifaces = interfaces() if ifaces is None else ifaces
    names = _names.get() if names is None else names
    order = [label for _, label in VPN_INTERFACES]
    vpn = []
    seen = {lan_ip}
    for name, ip in ifaces:
        label = vpn_label(name)
        if label is None or ip in seen:
            continue
        seen.add(ip)
        dns = names.get(label)
        vpn.append({"label": label, "url": f"http://{ip}:{port}/",
                    "name_url": f"http://{dns}:{port}/" if dns else ""})
    vpn.sort(key=lambda e: order.index(e["label"]))
    return [{"label": "Local network", "url": f"http://{lan_ip}:{port}/", "name_url": ""}, *vpn]
