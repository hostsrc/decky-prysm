"""py_modules/prysm/network.py: the URLs the QAM offers (local network, Tailscale, NetBird)."""

import sys

import pytest

from prysm import network

IFACES = [
    ("lo", "127.0.0.1"),
    ("wt0", "100.92.10.4"),          # NetBird, listed before Tailscale on purpose
    ("wlan0", "192.168.88.196"),
    ("docker0", "172.17.0.1"),
    ("tailscale0", "100.101.102.103"),
]


def test_local_network_first_then_tailscale_then_netbird():
    got = network.viewer_addresses(7770, "192.168.88.196", IFACES, {})
    assert [(e["label"], e["url"]) for e in got] == [
        ("Local network", "http://192.168.88.196:7770/"),
        ("Tailscale", "http://100.101.102.103:7770/"),
        ("NetBird", "http://100.92.10.4:7770/"),
    ]
    assert all(e["name_url"] == "" for e in got)


def test_dns_names_are_offered_next_to_the_ip():
    names = {"Tailscale": "steamdeck.example.ts.net", "NetBird": "steamdeck.netbird.cloud"}
    got = {e["label"]: e["name_url"] for e in network.viewer_addresses(7770, "192.168.88.196", IFACES, names)}
    assert got == {"Local network": "",
                   "Tailscale": "http://steamdeck.example.ts.net:7770/",
                   "NetBird": "http://steamdeck.netbird.cloud:7770/"}


def test_no_vpn_means_only_the_local_network():
    got = network.viewer_addresses(7770, "10.0.0.2", [("lo", "127.0.0.1"), ("eth0", "10.0.0.2")], {})
    assert got == [{"label": "Local network", "url": "http://10.0.0.2:7770/", "name_url": ""}]


def test_a_vpn_that_is_the_default_route_is_listed_once():
    got = network.viewer_addresses(7770, "100.101.102.103", [("tailscale0", "100.101.102.103")], {})
    assert [e["label"] for e in got] == ["Local network"]


@pytest.mark.parametrize("status, expected", [
    ({"Self": {"DNSName": "steamdeck.example.ts.net."}}, "steamdeck.example.ts.net"),
    ({"Self": {"DNSName": ""}}, None),
    ({"Self": None}, None),
    ({"Self": {"DNSName": 5}}, None),
    ({}, None),
    (None, None),
])
def test_tailscale_magicdns_name(status, expected):
    assert network.tailscale_name(status) == expected


@pytest.mark.parametrize("status, expected", [
    ({"fqdn": "steamdeck.netbird.cloud"}, "steamdeck.netbird.cloud"),
    ({"fqdn": ""}, None),
    ({"fqdn": ["x"]}, None),
    (None, None),
])
def test_netbird_name(status, expected):
    assert network.netbird_name(status) == expected


def test_missing_clis_give_no_names(monkeypatch):
    monkeypatch.setattr(network, "_cli", lambda tool: None)
    assert network.vpn_names() == {}


def test_names_are_cached_between_qam_polls():
    calls = []
    cache = network.NameCache(lambda: calls.append(1) or {"Tailscale": "x"}, ttl=60)
    assert cache.get() == cache.get() == {"Tailscale": "x"}
    assert len(calls) == 1


@pytest.mark.skipif(not sys.platform.startswith("linux"), reason="SIOCGIFADDR is Linux's ioctl")
def test_loopback_address_is_read_from_the_kernel():
    assert network.interface_ipv4("lo") == "127.0.0.1"
    assert network.interface_ipv4("no-such-if0") is None
