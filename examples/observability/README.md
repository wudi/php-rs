# php-rs Prometheus + Grafana Observability Example

![php-rs Runtime & FPM Observability Grafana Dashboard](../../docs/assets/grafana-runtime-metrics.png)

This directory provides a ready-to-run Prometheus + Grafana stack with a
pre-provisioned dark-mode dashboard (`php-rs Runtime & FPM Observability`) for
`php-rs php-fpm` (with `pm.metrics_path = /metrics` and `pm.status_path = /status`)
or `php-rs serve --metrics /metrics`.

## Quick Start

1. Configure `php-fpm.conf` with an independent metrics endpoint:

   ```ini
   [www]
   listen = 0.0.0.0:9000
   pm = static
   pm.max_children = 8
   pm.status_path = /status
   pm.metrics_path = /metrics
   ```

2. Point `prometheus.yml` at your Nginx / `php-rs serve` address (default:
   `host.docker.internal:18089`).

3. Start Prometheus and Grafana:

   ```sh
   docker compose -f examples/observability/docker-compose.yml up -d
   ```

4. Open Grafana at <http://localhost:3000/d/phprs-runtime-metrics/php-rs-runtime-and-fpm-observability>.
