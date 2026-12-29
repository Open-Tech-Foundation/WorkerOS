# WorkerOS website

Landing page, docs and playground, built with [AFW](https://afw.opentechf.org/) and
[esdev](https://esrun.opentechf.org/esdev) 0.33 or newer.

```sh
website/tools/playground.sh   # build the system and image for the playground
cd website
pnpm install
esdev start                   # develop on http://localhost:5173/
esdev build                   # build into dist/, or `tsr website` for all of this
esdev preview                 # try the build
```

- `tools/playground.sh` needs Docker and Go. Its output, `public/os`, is not in Git, so
  build before deploying: a host that only runs `esdev build` gets no playground.
- `dist/` works on any static host. `public/_headers` is for Cloudflare Pages.
