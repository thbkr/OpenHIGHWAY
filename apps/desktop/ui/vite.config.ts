import { defineConfig, type ProxyOptions } from "vite";
import react from "@vitejs/plugin-react";

const api: ProxyOptions = {
  target: "http://127.0.0.1:7420",
  ws: true,
  configure(proxy) {
    proxy.on("proxyReq", (proxyReq, req, res) => {
      const disconnect = () => {
        if (!res.writableEnded) proxyReq.destroy();
      };
      req.once("aborted", disconnect);
      // Node also closes a fully consumed request body while the job is still running.
      req.once("close", () => {
        if (!req.complete || req.socket.destroyed) disconnect();
      });
      res.once("close", disconnect);
      if (req.aborted || res.destroyed) disconnect();
    });
  },
};

export default defineConfig({
  plugins: [react()],
  server: {
    port: 5173,
    strictPort: true,
    proxy: { "/api": api },
  },
  preview: { proxy: { "/api": api } },
});
