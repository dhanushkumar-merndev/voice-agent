# A fixed HTTPS address for the backend

The quick tunnel (`cloudflared tunnel --url …`) gets a new random address
every time it starts, so after each restart you have to change
`PUBLIC_BASE_URL` and reconnect the number. A **named tunnel** keeps the same
address forever. It is free; you need a domain whose DNS is on Cloudflare.

Below, `example.com` stands for your domain and `voice` for the tunnel's name.

## One-time setup

1. Sign in (opens the browser; pick your domain):

   ```
   cloudflared tunnel login
   ```

2. Create the tunnel and point a name at it:

   ```
   cloudflared tunnel create voice
   cloudflared tunnel route dns voice api.example.com
   ```

   The first command prints the tunnel's ID and writes a credentials file
   to `~/.cloudflared/<ID>.json`.

3. Create `~/.cloudflared/config.yml`:

   ```yaml
   tunnel: voice
   credentials-file: /home/<you>/.cloudflared/<ID>.json
   ingress:
     - hostname: api.example.com
       service: http://localhost:8080
     - service: http_status:404
   ```

4. In the project's `.env`:

   ```
   PUBLIC_BASE_URL=https://api.example.com
   ```

## Every time

```
cloudflared tunnel run voice
```

Or run it in the background for good, starting with the computer:

```
sudo cloudflared service install
```

## After the first start

- Restart the backend so it picks up the new `PUBLIC_BASE_URL`.
- Dashboard → **Numbers** → your number → **Connect** once, so Plivo sends
  calls to the new address.
- The Android app: sign in again with `https://api.example.com`.

For the real launch, the VPS setup in the README (Caddy with two domains)
replaces this tunnel.
