export default {
  worker: {
    name: "epubview",
    compatibilityDate: "2026-12-23",
    domains: ["epubview.kumi.im"],
    observability: {
      enabled: true,
      traces: {
        enabled: true,
      },
    },
  },
};
