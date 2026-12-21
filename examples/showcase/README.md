# php-rs framework showcase

The default public URL is `https://examples.php-rs.com`. One Compose project
contains Caddy, the [php-rs Linux release](../../docs/releases.md), MySQL 8.4,
Redis 8.4 and the code for all six examples. The build uses the release's
built-in Composer and both checked-in lock files. The host needs Docker with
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
address only. WordPress uses the public canonical URL internally. Running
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
order amounts, stock, sales ranks, workshop seats and delivery counts.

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
