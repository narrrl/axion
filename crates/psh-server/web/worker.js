const ready = import("./pkg/psh_web.js").then(async ({ default: init, execute }) => {
  await init();
  return execute;
});
ready.then(() => postMessage({ ready: true }), () => {
  postMessage({ fatal: "The browser client could not load. Check that the WebAssembly assets were built and installed." });
});

self.onmessage = async ({ data: { id, command, payload } }) => {
  try {
    const execute = await ready;
    const value = await execute(command, payload);
    postMessage({ id, value });
  } catch (error) {
    postMessage({ id, error: typeof error === "string" ? error : "The browser client stopped. Sign out and try again." });
  }
};
