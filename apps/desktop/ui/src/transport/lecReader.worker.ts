import { savedLec } from "../savedLec";
import { HttpTransport } from "./client";

self.onmessage = async ({ data }: MessageEvent<string>) => {
  self.postMessage(await savedLec(new HttpTransport(), data));
};
