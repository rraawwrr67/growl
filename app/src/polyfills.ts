import { Buffer } from "buffer";

// @ton/core uses the Node-compatible Buffer API in its browser build too.
Object.assign(globalThis, { Buffer });
