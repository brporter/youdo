#!/usr/bin/env python3
"""Publish resource counters for the selected YouDo Compose project."""

import argparse
from collections import defaultdict
from concurrent.futures import ThreadPoolExecutor
import contextlib
import http.client
import json
import os
from pathlib import Path
import re
import socket
import sys
import tempfile
import time
from urllib.parse import urlencode

API_VERSION = "/v1.44"
PROJECT_LABEL = "com.docker.compose.project"
SERVICE_LABEL = "com.docker.compose.service"
SERVICES = {
    "app", "db", "workspace", "grafana", "collector", "prometheus", "tempo",
    "dashboard-gate", "container-metrics",
}
SOCKET_TIMEOUT = 4
NANOSECONDS_PER_SECOND = 1_000_000_000
PREFIX = "youdo_container_"
METRICS = {
    "cpu_seconds_total": ("counter", "CPU time consumed by all processes in the container."),
    "memory_bytes": ("gauge", "Memory charged to the container, including filesystem cache."),
    "memory_working_set_bytes": ("gauge", "Charged memory excluding inactive file cache."),
    "memory_limit_bytes": ("gauge", "Effective memory limit, including the host limit for uncapped containers."),
    "network_receive_bytes_total": ("counter", "Bytes received across the container network interfaces."),
    "network_transmit_bytes_total": ("counter", "Bytes sent across the container network interfaces."),
    "disk_read_bytes_total": ("counter", "Bytes read from block devices."),
    "disk_write_bytes_total": ("counter", "Bytes written to block devices."),
    "sample_timestamp_seconds": ("gauge", "Unix time of the last successful container sample."),
}


class DockerConnection(http.client.HTTPConnection):
    def __init__(self, socket_path):
        super().__init__("localhost", timeout=SOCKET_TIMEOUT)
        self.socket_path = socket_path

    def connect(self):
        self.sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        self.sock.settimeout(self.timeout)
        self.sock.connect(self.socket_path)


def docker_get(socket_path, path):
    with contextlib.closing(DockerConnection(socket_path)) as connection:
        connection.request("GET", API_VERSION + path)
        response = connection.getresponse()
        if response.status != http.HTTPStatus.OK:
            raise OSError(f"Docker stats request returned HTTP {response.status}")
        return json.load(response)


def resource_values(container, stats):
    # Docker reports cumulative CPU nanoseconds and memory in bytes.
    cpu = stats.get("cpu_stats", {}).get("cpu_usage", {}).get("total_usage")
    if cpu is not None:
        yield "cpu_seconds_total", cpu / NANOSECONDS_PER_SECOND

    memory = stats.get("memory_stats", {})
    if "usage" in memory:
        usage = memory["usage"]
        cache = memory.get("stats", {})
        inactive = cache.get("total_inactive_file", cache.get("inactive_file", 0))
        yield "memory_bytes", usage
        yield "memory_working_set_bytes", max(usage - inactive, 0)
    if "limit" in memory:
        yield "memory_limit_bytes", memory["limit"]

    # A sidecar sharing another container's network would double-count traffic.
    interfaces = stats.get("networks", {})
    mode = container.get("HostConfig", {}).get("NetworkMode", "")
    if interfaces and mode not in ("host", "none") and not mode.startswith("container:"):
        yield "network_receive_bytes_total", sum(net["rx_bytes"] for net in interfaces.values())
        yield "network_transmit_bytes_total", sum(net["tx_bytes"] for net in interfaces.values())

    block = stats.get("blkio_stats") or {}
    if "io_service_bytes_recursive" in block:
        # Docker encodes an idle Linux cgroup's empty list as null.
        io = block["io_service_bytes_recursive"] or []
        yield "disk_read_bytes_total", sum(entry["value"] for entry in io if entry["op"].lower() == "read")
        yield "disk_write_bytes_total", sum(entry["value"] for entry in io if entry["op"].lower() == "write")


def take_sample(socket_path, container):
    cid = container["Id"]
    service = container["Labels"][SERVICE_LABEL]
    if not re.fullmatch(r"[a-f0-9]{64}", cid):
        raise ValueError("Unexpected Docker container ID")

    try:
        stats = docker_get(socket_path, f"/containers/{cid}/stats?stream=false&one-shot=true")
    except (OSError, http.client.HTTPException) as error:
        # A container may stop or be replaced while the other samples complete.
        print(f"{service}: {error}", file=sys.stderr)
        return None

    values = dict(resource_values(container, stats))
    if not values:
        return None
    values["sample_timestamp_seconds"] = time.time()
    return f'service="{service}",container_id="{cid[:12]}"', values


def collect(socket_path, project):
    filters = {"label": [f"{PROJECT_LABEL}={project}"]}
    containers = docker_get(socket_path, "/containers/json?" + urlencode({"filters": json.dumps(filters)}))
    selected = [
        container for container in containers
        if container.get("Labels", {}).get(PROJECT_LABEL) == project
        and container["Labels"].get(SERVICE_LABEL) in SERVICES
        and container["Labels"].get("com.docker.compose.oneoff", "").lower() != "true"
    ]

    # Concurrent requests keep a slow Docker stats response from blocking the project.
    series = defaultdict(list)
    with ThreadPoolExecutor(max_workers=4) as pool:
        results = pool.map(lambda container: take_sample(socket_path, container), selected)
        for sample in results:
            if sample is None:
                continue
            labels, values = sample
            for metric, value in values.items():
                series[metric].append(f"{PREFIX}{metric}{{{labels}}} {value}")
    return series


def publish(folder, series):
    # The exporter should see complete snapshots even during a concurrent scrape.
    with tempfile.NamedTemporaryFile(mode="w", dir=folder, delete=False) as output:
        source = Path(output.name)
        try:
            for metric, rows in sorted(series.items()):
                kind, description = METRICS[metric]
                output.write(f"# HELP {PREFIX}{metric} {description}\n")
                output.write(f"# TYPE {PREFIX}{metric} {kind}\n")
                output.write("\n".join(sorted(rows)) + "\n")
            output.flush()
            source.chmod(0o644)
            source.replace(folder / "containers.prom")
        finally:
            source.unlink(missing_ok=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--project", required=True)
    parser.add_argument("--socket", default="/var/run/docker.sock")
    parser.add_argument("--interval", type=int, default=0)
    parser.add_argument("directory", type=Path)
    arguments = parser.parse_args()
    while True:
        publish(arguments.directory, collect(arguments.socket, arguments.project))
        if arguments.interval <= 0:
            return
        time.sleep(arguments.interval)


if __name__ == "__main__":
    main()
