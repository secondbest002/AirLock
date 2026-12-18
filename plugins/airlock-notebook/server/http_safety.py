"""Shared outbound HTTP safety helpers for AirLock NotebookAir.

Enforces HTTPS-only (with an explicit opt-in for Zotero's loopback HTTP API),
blocks loopback/private/link-local/reserved IPs on both the initial request and
every redirect hop, and caps response body reads at MAX_HTTP_BYTES.
"""

from __future__ import annotations

import ipaddress
import socket
import urllib.parse
import urllib.request
from typing import Mapping

MAX_HTTP_BYTES = 10 * 1024 * 1024  # 10 MiB hard cap per response
MAX_REDIRECTS = 5


class UnsafeUrlError(ValueError):
    """Raised when an outbound URL fails scheme or IP-safety validation."""


def _is_disallowed_ip(
    ip: ipaddress.IPv4Address | ipaddress.IPv6Address,
    *,
    allow_loopback: bool = False,
) -> bool:
    if allow_loopback and ip.is_loopback:
        return False
    return (
        ip.is_private
        or ip.is_loopback
        or ip.is_link_local
        or ip.is_multicast
        or ip.is_reserved
        or ip.is_unspecified
    )


def _resolve_host_ips(hostname: str) -> list[ipaddress.IPv4Address | ipaddress.IPv6Address]:
    try:
        return [ipaddress.ip_address(hostname)]
    except ValueError:
        pass

    try:
        infos = socket.getaddrinfo(hostname, None, type=socket.SOCK_STREAM)
    except OSError as exc:
        raise UnsafeUrlError(f"Could not resolve host '{hostname}': {exc}") from exc

    ips: list[ipaddress.IPv4Address | ipaddress.IPv6Address] = []
    seen: set[str] = set()
    for info in infos:
        raw_ip = info[4][0]
        if raw_ip not in seen:
            seen.add(raw_ip)
            ips.append(ipaddress.ip_address(raw_ip))
    return ips


def validate_outbound_url(
    url: str,
    *,
    allow_loopback_http: bool = False,
) -> str:
    """Validate URL scheme and resolved IP addresses against SSRF targets."""
    parsed = urllib.parse.urlparse(url)
    scheme = (parsed.scheme or "").lower()
    hostname = parsed.hostname

    if not hostname:
        raise UnsafeUrlError(f"URL is missing a hostname: {url!r}")

    if scheme == "https":
        pass
    elif scheme == "http" and allow_loopback_http:
        # Plain HTTP is permitted solely for loopback hosts (e.g., Zotero 7 Local API).
        ips = _resolve_host_ips(hostname)
        if not ips or not all(ip.is_loopback for ip in ips):
            raise UnsafeUrlError(
                f"Plain HTTP is only allowed for loopback hosts; rejected {url!r}."
            )
        return url
    else:
        raise UnsafeUrlError(f"Only https:// URLs are allowed; rejected {url!r}.")

    ips = _resolve_host_ips(hostname)
    if not ips:
        raise UnsafeUrlError(f"Host '{hostname}' did not resolve to any IP address.")
    for ip in ips:
        if _is_disallowed_ip(ip, allow_loopback=False):
            raise UnsafeUrlError(
                f"Outbound request to disallowed IP {ip} (host '{hostname}') is blocked."
            )
    return url


class _SafeRedirectHandler(urllib.request.HTTPRedirectHandler):
    def __init__(
        self,
        *,
        allow_loopback_http: bool = False,
        max_redirects: int = MAX_REDIRECTS,
    ) -> None:
        super().__init__()
        self._allow_loopback_http = allow_loopback_http
        self._max_redirects = max_redirects
        self._redirect_count = 0

    def redirect_request(self, req, fp, code, msg, headers, newurl):  # type: ignore[override]
        self._redirect_count += 1
        if self._redirect_count > self._max_redirects:
            raise UnsafeUrlError(
                f"Too many redirects (>{self._max_redirects}) for {req.full_url!r}."
            )
        resolved = urllib.parse.urljoin(req.full_url, newurl)
        validate_outbound_url(resolved, allow_loopback_http=self._allow_loopback_http)
        return super().redirect_request(req, fp, code, msg, headers, resolved)


def safe_http_request(
    url: str,
    *,
    headers: Mapping[str, str] | None = None,
    data: bytes | None = None,
    method: str = "GET",
    timeout: float = 8.0,
    max_bytes: int = MAX_HTTP_BYTES,
    allow_loopback_http: bool = False,
) -> tuple[bytes, dict[str, str]]:
    """Perform a validated outbound HTTP request and return (body_bytes, lower_headers)."""
    validate_outbound_url(url, allow_loopback_http=allow_loopback_http)
    opener = urllib.request.build_opener(
        _SafeRedirectHandler(allow_loopback_http=allow_loopback_http)
    )
    req = urllib.request.Request(
        url,
        data=data,
        headers=dict(headers or {}),
        method=method,
    )
    with opener.open(req, timeout=timeout) as resp:
        body = resp.read(max_bytes + 1)
        if len(body) > max_bytes:
            raise ValueError(
                f"HTTP response from {url!r} exceeded MAX_HTTP_BYTES ({max_bytes} bytes)."
            )
        resp_headers = {k.lower(): v for k, v in resp.headers.items()}
    return body, resp_headers
