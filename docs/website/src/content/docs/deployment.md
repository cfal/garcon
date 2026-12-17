---
title: "Deployment and networking"
description: "Expose Garcon safely through HTTPS, preserve URL prefixes and WebSocket upgrades, and configure public controller and worker addresses."
---

Run a controller on a machine you trust, then expose only the endpoints your browsers and workers need. Garcon is a single-user workspace with authentication enabled by default.

## Local and remote access

The default controller listens on `127.0.0.1:8080`. For a proxy on the same host, leave that loopback binding in place. For a container or a separate protected proxy, bind to the reachable interface and restrict backend access with firewall or network rules.

```sh
garcon-controller --bind-address 127.0.0.1 --port 8080 \
  --public-url https://garcon.example.com
```

Complete account setup over loopback before opening public access. Then confirm sign-in through the public URL. Use HTTPS for remote browser access. Do not use the trusted-local authentication bypass for an Internet-facing server.

## Reverse proxy

Garcon uses ordinary HTTP plus WebSocket upgrades. A complete proxy must forward browser `/ws` and executor endpoints, not just the homepage. Remote executors open two concurrent sockets to the same endpoint for primary control and bulk traffic.

For nginx with TLS already configured, define the upgrade map in the `http` context:

```nginx
map $http_upgrade $connection_upgrade {
    default upgrade;
    '' close;
}
```

Inside the HTTPS `server`, preserve paths and upgrade headers:

```nginx
client_max_body_size 50m;

location / {
    proxy_pass http://127.0.0.1:8080;
    proxy_http_version 1.1;
    proxy_set_header Host $host;
    proxy_set_header Upgrade $http_upgrade;
    proxy_set_header Connection $connection_upgrade;
    proxy_read_timeout 3600s;
}
```

These blocks assume certificate issuance, HTTP-to-HTTPS redirects and access controls are configured separately. Forwarded headers do not determine Garcon's public URL; set `--public-url` explicitly.

To rate-limit by client address behind a single trusted nginx proxy, add these directives inside the location and start the controller with `--trust-proxy`. Only enable this when clients cannot reach the backend directly and the proxy overwrites both headers.

```nginx
proxy_set_header X-Forwarded-For $remote_addr;
proxy_set_header X-Real-IP $remote_addr;
```

The body limit matches Garcon's default 50 MiB request limit (`GARCON_MAX_REQUEST_BODY_SIZE=52428800`). Keep the proxy limit aligned if you change that setting. nginx's default 1 MiB limit can reject attachments and file saves with HTTP 413 before Garcon receives them; individual attachment limits still apply.

## Path prefixes

The same built application can run at a nested mount without rebuilding:

```sh
garcon-controller --base-path /tools/garcon \
  --public-url https://garcon.example.com/tools/garcon/
```

Use `location /tools/garcon/` with `proxy_pass http://127.0.0.1:8080` and no trailing slash on `proxy_pass`. Preserve the original prefix; do not strip it or rewrite response bodies. The bare mount redirects to its slash form, retaining the query. Requests outside the configured mount return 404.

The public URL's path must match the base path. Forwarding headers do not infer a path rewrite. Run the production build through Garcon, not a generic static server or `vite preview`, because Garcon injects the runtime mount.

One origin is intended for one Garcon installation. URL prefixes do not isolate browser storage. When moving an installation to another prefix, close its tabs and clear the old service worker and site data. This removes browser-local preferences and drafts, not server chats.

## Worker networking

Public executor URLs may use custom paths and query strings. Route both WebSocket upgrades to the appropriate internal path. A worker that dials the controller needs access to `/executor/<executor-id>` under the configured mount. A controller that dials a listening worker uses that worker's `/executor` endpoint, or its configured proxy path. Do not expose unrelated controller routes solely to connect a worker.

Keep TLS certificate verification enabled. For a worker behind a TLS terminator, use `--no-tls` only on its protected backend and advertise the external `wss:` endpoint. Noise encryption does not secure browser HTTP or conceal outer transport metadata. See [Connecting a machine](/executors/connect/).

## Verify a deployment

Test sign-in, a normal chat, an interactive terminal and a file read through the public URL. Connect a worker and inspect both primary readiness and bulk health. Refresh a deep application URL. Check generated share and onboarding URLs for the correct scheme, host and prefix before distributing them.
