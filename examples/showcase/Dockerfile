FROM caddy:2-alpine AS gateway
COPY Caddyfile /etc/caddy/Caddyfile
COPY public /srv
RUN SITE_ADDRESS=examples.php-rs.com caddy validate --config /etc/caddy/Caddyfile

FROM prom/prometheus:v3.17.0 AS prometheus
COPY monitoring/prometheus.yml /etc/prometheus/prometheus.yml
RUN promtool check config /etc/prometheus/prometheus.yml

FROM python:3.13-alpine AS dashboard
COPY --from=dashboards /php-rs-runtime-dashboard.json /base.json
COPY monitoring/dashboard.py /dashboard.py
RUN python3 /dashboard.py /base.json /runtime.json

FROM grafana/grafana:13.4.0 AS grafana
COPY monitoring/grafana.ini /etc/grafana/grafana.ini
COPY monitoring/dashboards.yml /etc/grafana/provisioning/dashboards/showcase.yml
COPY monitoring/datasources.yml /etc/grafana/provisioning/datasources/showcase.yml
COPY --from=dashboard /runtime.json /etc/grafana/dashboards/runtime.json

FROM python:3.13-alpine AS verify
COPY verify.py /verify.py
ENTRYPOINT ["python3", "/verify.py", "http://127.0.0.1:9080"]

FROM engine AS app
WORKDIR /app
COPY composer.json composer.lock ./
RUN --mount=type=cache,target=/root/.cache/composer php-rs composer install --no-dev --no-plugins --no-scripts --prefer-dist --no-interaction
WORKDIR /app/ci
COPY ci/composer.* ./
RUN --mount=type=cache,target=/root/.cache/composer php-rs composer install --no-dev --no-plugins --no-scripts --prefer-dist --no-interaction \
    && cp -r vendor/codeigniter4/appstarter/app . && mkdir -p public writable/cache writable/logs
WORKDIR /app
COPY src src
RUN cp src/wp-config.php vendor/johnpbloch/wordpress-core/ \
    && cp src/Routes.php ci/app/Config/Routes.php \
    && cp ci/vendor/codeigniter4/appstarter/public/index.php ci/public/ \
    && mkdir -p public bootstrap/cache storage/logs storage/framework/views var/cache \
    && chown -R 10001:10001 ci/writable bootstrap/cache storage var \
    && php-rs -v > /app/build.txt
USER 10001:10001
ENTRYPOINT ["/bin/sh", "-ec", "php-rs src/seed.php && exec php-rs -d display_errors=0 -d log_errors=1 -d memory_limit=256M serve --listen 0.0.0.0:8080 --docroot /app/public --router /app/src/router.php --workers 4 --metrics /metrics"]
