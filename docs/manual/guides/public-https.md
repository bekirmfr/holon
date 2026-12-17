# A public HTTPS address

Holon's servers speak plain HTTP/1.1 and listen on 127.0.0.1. That is right for a machine of
your own, but a webhook sender like Stripe needs a public `https://` address. This guide puts
HTTPS in front, with a reverse proxy or a tunnel.

There are two things you might expose, and they are separate:

- **a deployed flow's port** (8103 for the Stripe flow): what callers and webhooks reach. Each
  server flow has its own port. This is what most people need.
- **the server and editor** (7420): only if people should use the editor from other machines.

## What to know first

- **TLS ends in front of Holon.** Holon serves plain HTTP and leaves TLS to what stands in front
  of it, as most internal services do: your ingress, load balancer or API gateway, or a proxy
  like Caddy. That layer already has the certificates, and in a cluster a service mesh can
  encrypt the hop to Holon too. Otherwise keep that hop on the same machine, or on a private
  network you trust. `holon serve` warns when it listens beyond this machine.
- **A flow's port has no sign-in.** Anyone who can reach it can call its routes. A flow guards
  itself: a verified signature (`stripe.verify`), or a token compared with `secure_equals` (the
  `guarded-api` sample). Everything else is answered as the flow says.
- **Limits on a flow's port**: a body of at most 10 MiB (413 past that), 10 seconds to send the
  headers and 30 for the body, 30 seconds for a caller to take each part of an answer (a caller
  that stops reading is disconnected), 1024 connections at once, and `max_concurrent_runs` runs
  at once (64 by default; 503 with `Retry-After` past it). There is no rate limit: put one in the
  proxy if you need it.
- **Forwarded headers** (`X-Forwarded-For` and the like) reach the flow as ordinary headers,
  `req.headers["x-forwarded-for"]`. A flow's port doesn't read them itself.

## A reverse proxy: Caddy

[Caddy](https://caddyserver.com) gets and renews certificates by itself. With a DNS name pointing
at the machine, a `Caddyfile` of:

```
hooks.example.com {
	reverse_proxy 127.0.0.1:8103
}
```

and `caddy run` in its folder, `https://hooks.example.com/stripe` reaches the Stripe flow. Any
proxy works the same way (nginx, Traefik, a cloud load balancer): forward HTTPS to the flow's port
on 127.0.0.1.

The proxy passes on the name it was reached by (`Host: hooks.example.com`), and a flow's port
answers only an address, `localhost`, or a name the server was given, so give it the name:

```sh
holon serve --allow-host hooks.example.com
```

Without it the flow answers 421, saying so. (This keeps a web page you open, whose name was
pointed at your machine, from reading what your flows answer: DNS rebinding.) Or have the proxy
send the address instead: `reverse_proxy 127.0.0.1:8103 { header_up Host {upstream_hostport} }`.

Several flows can share one name, by path:

```
hooks.example.com {
	handle /stripe* {
		reverse_proxy 127.0.0.1:8103
	}
	handle /notes* {
		reverse_proxy 127.0.0.1:8102
	}
}
```

### The proxy on another machine

Flows listen on 127.0.0.1 unless the server is told otherwise. For a proxy on another machine of
your private network, start the server with the address its flows should listen on:

```sh
holon serve --data-host 10.0.0.5
```

(`0.0.0.0` listens on every interface; only do that behind a firewall.) The flows' ports then take
connections from the network, unencrypted, so keep them off the public internet and let only the
proxy reach them.

## A tunnel

For testing, or a machine with no public address, a tunnel gives a public HTTPS address with no
DNS or certificates:

```sh
cloudflared tunnel --url http://127.0.0.1:8103
```

prints an `https://….trycloudflare.com` address that reaches the flow, with
`--http-host-header 127.0.0.1` so the flow is asked by its address (or start the server with
`--allow-host` and the tunnel's name). `ngrok http 8103 --host-header=rewrite` does the same. A quick tunnel's address changes each time it starts, so update the webhook's endpoint
(and, for Stripe, its signing secret) when it does. For something lasting, use a named tunnel or
a proxy.

## Exposing the editor

To use the editor from other machines, proxy the server's own address:

```
holon.example.com {
	reverse_proxy 127.0.0.1:7420
}
```

and tell the server the name it is reached by, and the origin the editor's pages come from:

```sh
holon serve --allow-host holon.example.com --allow-origin https://holon.example.com --trust-proxy 127.0.0.1
```

- `--allow-host`: the server answers only requests whose `Host` is localhost or a name it was
  given (its flows' ports, an address too), which keeps other sites from reaching it through your
  browser. Give the name the proxy
  passes on (and `name:port` if the public port differs from the one it listens on).
- `--allow-origin`: the editor's own requests carry their page's origin, which must be one the
  server knows.
- `--trust-proxy`: the address the proxy connects from (here this machine's). The server counts
  wrong passwords, and requests at once, by the address they come from; through a proxy every
  request comes from the proxy, so without it five wrong passwords for a name from anywhere lock
  that name for everyone, and one client's slow requests hold everyone's share. With it, the
  server reads whom the proxy forwarded for (`X-Forwarded-For`, which Caddy sends; nginx needs
  `proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;`). Trust only your proxy's
  address: any program that connects from it can write a forwarded address of its choosing. The
  server says so, once, when a proxy it doesn't trust forwards a request.

Everyone still signs in. Use long passwords, or an identity provider (the admin page), and
give agents and services the narrowest role that works.

From another machine, the command line reaches the server at the same address. A person signs in
once with their name and password, and the other commands then sign in as them:

```sh
holon login --server https://holon.example.com
holon decide payouts
```

An agent or a service uses its own token instead (`HOLON_TOKEN`, or `holon mcp setup --server
https://holon.example.com` for an agent's host). The command line sends a password or a token
over https only, never plain http to another machine.

To reach the server from your network without a proxy, `--at 0.0.0.0:7420 --allow-host NAME`
listens on every interface and answers to the name others use for it (without `--allow-host`, a
request naming the machine's address is answered 403: the server answers only to localhost and
the names it is given), still unencrypted (the server warns so): only on a network you trust. The command line
on another machine then reaches it through an SSH tunnel (`ssh -L 7420:localhost:7420 HOST`, then
`--server 7420`), since it sends no password or token over plain http.

## Checking it

```sh
curl -i https://hooks.example.com/stripe -X POST -d '{}'
```

should answer `400` from the Stripe flow (the request isn't signed), and appear as a run in the
editor's view mode. If the editor says **⚠ not answering** for the deployment, the words after it
say why and what to do: when another program holds its port, free that port or give the flow
another one in its Settings.
