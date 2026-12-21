# php-rs framework showcase

The default public URL is `https://examples.php-rs.com`. One Compose project
contains Caddy, a source build of php-rs, MySQL 8.4, Redis 8.4, Prometheus,
Grafana and the code for all six examples. The build uses php-rs's built-in
Composer and both checked-in lock files. The host needs Docker with
Compose v2.20.2 or newer, an internet connection for the first build, and no
host PHP, Composer or Node installation.

## Deploy

From the repository root on the target Linux amd64 or arm64 Docker host:

```sh
cd examples/showcase
docker compose up -d --build --wait
docker compose ps
```

For a remote host, select its Docker context before running the same commands.
The build packages the application, Caddy configuration and UI into images.
Keep the repository layout intact. Compose uses the sibling observability
dashboard and the [Linux release toolchain](../../docker/linux-release/Dockerfile).
The `secrets` and `app` services share the runtime image built from the exact
`PHP_RS_REVISION` in `compose.yaml`. The first build downloads that revision
and compiles both binaries with all features. The published image supplies
the Linux libraries. Check the running Git revision on `/runtime/`.

For a small server, build the images on a machine of the same architecture
and transfer them with `docker image save` and `docker image load`. Include
`php-rs-examples-secrets`, `php-rs-examples-app`, `php-rs-examples-gateway`,
`php-rs-examples-grafana` and `php-rs-examples-prometheus`. Then run
`docker compose up -d --no-build --wait` on the server.

No source directories are mounted from the server. To check the whole stack
before DNS propagates, run this from the same directory:

```sh
docker compose run --rm --build --no-deps verify
```

The temporary verifier shares the gateway's network namespace and requests
the same routes on its loopback listener. Port 9080 stays inside the container.

Point the `examples.php-rs.com` A record at the host's public IPv4 address.
Only publish an AAAA record if IPv6 reaches the same gateway. Allow inbound
TCP 80 and 443 and outbound HTTPS from Caddy. Forward both ports if the host
is behind NAT. Caddy redirects HTTP and manages the certificate once DNS and
the public ports are working. Check `docker compose logs gateway` for issuance
status. Compose readiness covers the gateway, application and dependencies. Verify
public TLS separately after DNS propagates.

## Local preview

Use the bundled loopback-only settings for a preview without public DNS.
Run these commands from this directory:

```sh
docker compose --env-file preview.env up -d --build --wait
python3 verify.py http://127.0.0.1:18655
```

Open [the preview](http://127.0.0.1:18655/). The preview changes the gateway
address and Grafana root URL. WordPress uses the public canonical URL internally. Running
the deployment command without `--env-file preview.env` switches the same
project to public ports and automatic HTTPS.

## What visitors can verify

Select **Open WordPress** on the home page or the data inspector to go
straight to the blog at `/projects/wordpress/`. The other **Open** links
follow the same `/projects/<name>/` pattern. Each project serves HTML
directly from php-rs and supports filtering without JavaScript.
**Inspect data** returns to the corresponding interactive view.
**Official site** opens the upstream project's website in a new tab.

| Page | Executed by php-rs | Data from the seeded MySQL database |
| --- | --- | --- |
| `/laravel/` | Laravel HTTP kernel, routing, Eloquent `belongsTo` and eager loading | 96 orders with product totals and shipping status |
| `/wordpress/` | WordPress core, WP_Query, post meta | 9 field notes filtered by activity |
| `/yii/` | Yii 2 web controller and ActiveRecord | 18 products ordered by available stock |
| `/symfony/` | Symfony FrameworkBundle kernel and Doctrine DBAL | Transit times grouped by carrier and city |
| `/codeigniter/` | CodeIgniter 4 application, Model and MySQLi | Capacity and enrollment for 18 workshops |
| `/redis/` | PDO and native Redis sorted sets | Product sales ranked from the same 96 orders |
| `/runtime/` | Live build, compatibility target, SAPI and extensions | MySQL and Redis server versions |

Caddy serves the static UI from `public/` and proxies `/api/*` and `/projects/*` to
`php-rs serve`. Every example loads its framework or native extension on
each request. The shared Redis layer caches query results per example and
filter for 60 seconds. Select **Query database** to rerun a query and replace its
cached result, then **Repeat request** to see a hit. The timer covers routing through
result preparation, excluding response serialization and network time.
This is a read-only demonstration with generated data. WordPress serves
both the JSON feed and a custom Field Notes template with individual posts.
Its installer, administration screens and source tree are
outside the public web root.

```sh
curl -i 'https://examples.php-rs.com/api/laravel?fresh=1'
curl -i 'https://examples.php-rs.com/api/laravel'
python3 verify.py
```

The optional Python 3 check uses only the standard library. It verifies
gateway responses, runtime identity, filter results, caching, article content,
order amounts, stock, sales ranks, workshop seats, delivery counts, dashboard
permissions, gateway restrictions and live metric values.

## Public runtime monitoring

Open [Grafana](https://examples.php-rs.com/grafana/) from the navigation bar.
At image build time, [dashboard.py](monitoring/dashboard.py) adapts the
[shared runtime dashboard](../observability/grafana/dashboards/php-rs-runtime-dashboard.json)
for `php-rs serve`. The public version uses HTTP server health and worker counts
in place of FPM pool data. It adds response status, HTTP latency percentiles
and totals since startup. Change the shared JSON for changes common to both
dashboards. Rebuild the Grafana image to apply them.

The dashboard refreshes every 30 seconds. Prometheus scrapes the server's
native `/metrics` endpoint every five seconds. VM completions include application
health checks. The HTTP request total also includes the native metrics scrapes,
which bypass the VM. CPU usage is relative to one core. Rates and percentiles
need at least two samples. GC pause percentiles require a collection in the
five-minute window. Idle fiber counters can stay at zero.

Grafana runs with an anonymous Viewer and no initial admin, login, signup or
editable data source. Its database lives in memory and is recreated from the
files in `monitoring/` on startup. Caddy strips credentials and only forwards
the dashboard, its assets and discovery metadata, plus two read-only POST
operations for metric queries and feature flag evaluation. Management routes,
the data source proxy and raw scrape paths stay private. Neither monitoring
container publishes a host port or joins the MySQL and Redis network.

Treat every series in this dedicated Prometheus instance as public. Viewers can
submit PromQL queries beyond those shown on the dashboard. Keep private scrape
targets and credentials out of this stack. The `metrics` volume retains up to
three days of history with a 256 MiB size target. Reserve extra disk space for
the write-ahead log, active chunks and compaction. When changing the domain,
set `GRAFANA_ROOT_URL` to the full public URL ending in `/grafana/`.
After Grafana upgrades, check the dashboard in a browser and rerun the verifier
before updating the gateway's list of permitted routes.

## Operations

- The one-shot `secrets` service creates credentials in the `keys` volume.
  The application runs as UID 10001. Only the gateway publishes ports.
- The application creates the schema and seeds the store in a transaction.
  It installs WordPress on first use. On restart it refreshes English sample
  text by primary key and article slug, preserving IDs in existing volumes.
  The Redis cache is disposable. Back up `database`, `keys` and
  `certificates` together. Keep those volumes when rebuilding or moving the site.
- Run `docker compose logs --tail=100 app gateway` to diagnose startup.
  Use `docker compose down` to stop the stack while keeping data. Rebuild
  with the same startup command after changing code, static files or dependencies.
- The framework and Redis marks in `public/icons/` come from
  [Devicon v2.17.0](https://github.com/devicons/devicon/tree/v2.17.0/icons)
  under the [included MIT license](public/icons/LICENSE). The WordPress icon
  uses blue. Trademarks belong to their respective owners.
