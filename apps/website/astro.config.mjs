import { defineConfig, passthroughImageService } from "astro/config";

// A static content site deployed to Cloudflare Workers via Static Assets
// (see wrangler.jsonc). No adapter is needed for static output.
export default defineConfig({
  site: "https://qlipq.com",
  // Guide screenshots are committed as lossless WebP (converted with ffmpeg), so they ship as-is
  // and the build needs no Sharp dependency.
  image: {
    service: passthroughImageService(),
  },
});
