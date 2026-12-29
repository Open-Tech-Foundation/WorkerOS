# WorkerOS website

Landing page, docs and playground, built with [AFW](https://afw.opentechf.org/) and
[esdev](https://esrun.opentechf.org/esdev) 0.33 or newer.

```sh
tsr site           # develop on http://localhost:5173/
tsr site-build     # build into dist/, with a fresh playground
tsr site-preview   # try the build
tsr site-test      # test the build in three browsers
```

- `tsr site` builds the playground's system once. After changing the kernel or the SDK,
  run `tsr site-os`.
- The playground needs Docker and Go to build, and its output, `public/os`, is not in Git:
  a host that only runs `esdev build` gets no playground, so build before deploying.
- `dist/` works on any static host. `public/_headers` is for Cloudflare Pages.
