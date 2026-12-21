"""Adapt the shared php-rs Grafana dashboard to the public HTTP server."""

from copy import deepcopy
import json
from pathlib import Path
import sys

board = json.loads(Path(sys.argv[1]).read_text())
board.update(uid="php-rs", title="Runtime", editable=False, refresh="30s",
             tags=["php-rs", "serve", "runtime"], time={"from": "now-30m", "to": "now"})
board["annotations"]["list"] = [{
    "builtIn": 1, "datasource": {"type": "grafana", "uid": "-- Grafana --"},
    "enable": False, "hide": True, "name": "Annotations & Alerts", "type": "dashboard",
}]
panels = {panel["id"]: panel for panel in board["panels"]}
for panel in panels.values():
    panel["gridPos"]["y"] += 3
    # Smooth sparse traffic and include multiple scrapes in every rate.
    for target in panel["targets"]:
        target["expr"] = (target["expr"].replace("[15s]", "[2m]").replace("[20s]", "[2m]")
                          .replace("[30s]", "[5m]"))

panels[1]["title"] = "HTTP server"
panels[1]["targets"] = [{"refId": "A", "expr": 'up{job="php-rs"}', "instant": True, "range": False}]
panels[2]["title"] = "VM throughput"
panels[2]["fieldConfig"]["defaults"]["decimals"] = 2
panels[2]["description"] = "Includes health checks. Native Prometheus scrapes bypass the PHP VM."
panels[3]["title"] = "Cache hit ratio"
panels[4]["title"] = "Cached scripts"
panels[5]["title"] = "Process RSS"
panels[6]["title"] = "Process CPU"
panels[6]["description"] = "100% represents one CPU core."
workers = panels[7]
workers["title"] = "VM completions, active VMs & HTTP workers"
workers["targets"][0]["legendFormat"] = "VM completions / s"
workers["targets"][2].update(expr="phprs_workers", legendFormat="HTTP workers")
workers["fieldConfig"]["overrides"][1]["matcher"]["options"] = "HTTP workers"
panels[9]["description"] = "Pause percentiles are only available in windows with a garbage collection."
panels[9]["fieldConfig"]["defaults"]["noValue"] = "No GC pauses"

# Reuse the shared graph styles, percentile colors and legends for HTTP panels.
responses = deepcopy(panels[8])
responses.update(id=13, title="HTTP responses by status", gridPos=dict(x=0, y=31, w=12, h=8))
responses["fieldConfig"]["defaults"]["unit"] = "reqps"
responses["fieldConfig"]["overrides"] = []
responses["targets"] = [{"refId": "A", "expr": "sum by (code) (rate(phprs_responses_by_status_total[2m]))",
                         "legendFormat": "{{code}}"}]
latency = deepcopy(panels[9])
latency.update(id=14, title="HTTP worker latency", gridPos=dict(x=12, y=31, w=12, h=8),
               description="Estimated worker response times over two minutes, including health checks.")
del latency["fieldConfig"]["defaults"]["noValue"]
for target in latency["targets"]:
    target["expr"] = target["expr"].replace("phprs_runtime_gc_pause_seconds_bucket[5m]",
                                            "phprs_request_duration_seconds_bucket[2m]")
board["panels"].extend([responses, latency])
for i, (title, expr, unit) in enumerate([
    ("Server uptime", "phprs_uptime_seconds", "s"),
    ("All HTTP requests", "phprs_requests_total", "locale"),
    ("Completed VMs", "phprs_runtime_vm_completed_total", "locale"),
    ("GC runs", "phprs_runtime_gc_runs_total", "locale"),
    ("Cycles reclaimed", "phprs_runtime_gc_cycles_collected_total", "locale"),
    ("Fibers started", "phprs_runtime_fibers_started_total", "locale"),
]):
    stat = deepcopy(panels[4])
    stat.update(id=16 + i, title=title, gridPos=dict(x=i * 4, y=39, w=4, h=4),
                targets=[{"refId": "A", "expr": expr, "instant": True, "range": False}])
    stat["fieldConfig"]["defaults"]["unit"] = unit
    stat["options"]["graphMode"] = "none"
    if expr == "phprs_requests_total":
        stat["description"] = "Includes health checks and native Prometheus scrapes."
    board["panels"].append(stat)
board["panels"].insert(0, {
    "id": 15, "type": "text", "title": "", "transparent": True,
    "gridPos": dict(x=0, y=0, w=24, h=3),
    "options": {"mode": "markdown", "content": "## php-rs runtime\n[← Examples](/) · [Server details](/runtime/) · Read only"},
})

output = json.dumps(board, ensure_ascii=False)
if "phpfpm_" in output or "FPM" in output or "WordPress" in output:
    raise ValueError("Unexpected FPM or WordPress content in the serve dashboard")
Path(sys.argv[2]).write_text(output)
