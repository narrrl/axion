The PDF.js archive contains the unmodified browser modules, character maps,
standard fonts, image decoders and licenses from Mozilla’s npm distribution
of pdfjs-dist 5.4.624. scripts/build-web.sh extracts it beside the WASM client
so document rendering has no runtime dependency on a CDN.
