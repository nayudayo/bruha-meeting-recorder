// Downloads the two model files the transcribe real-model test needs and checks them against
// pinned SHA256 values (the Hugging Face LFS oids).
//
//   node scripts/fetch-test-models.mjs <folder>
//
// Files already in <folder> with the right hash are left alone. A wrong hash fails loudly: the
// download is deleted and the script exits 1. Then point the test at the folder:
//   BRUHA_TEST_MODEL_DIR=<folder> cargo test -p transcribe --release --test real_model -- --ignored
import { createHash } from "node:crypto";
import { createReadStream, createWriteStream } from "node:fs";
import { mkdir, rename, rm, stat } from "node:fs/promises";
import { join, resolve } from "node:path";
import { Readable } from "node:stream";
import { pipeline } from "node:stream/promises";

const FILES = [
  {
    name: "ggml-small-q8_0.bin",
    url: "https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-small-q8_0.bin",
    sha256: "49c8fb02b65e6049d5fa6c04f81f53b867b5ec9540406812c643f177317f779f",
    bytes: 264464607,
  },
  {
    name: "ggml-silero-v6.2.0.bin",
    url: "https://huggingface.co/ggml-org/whisper-vad/resolve/main/ggml-silero-v6.2.0.bin",
    sha256: "2aa269b785eeb53a82983a20501ddf7c1d9c48e33ab63a41391ac6c9f7fb6987",
    bytes: 885098,
  },
];

async function sha256Of(path) {
  const hash = createHash("sha256");
  await pipeline(createReadStream(path), hash);
  return hash.digest("hex");
}

async function exists(path) {
  try {
    await stat(path);
    return true;
  } catch (error) {
    if (error.code === "ENOENT") return false;
    throw error;
  }
}

async function download(url, to) {
  const response = await fetch(url, { redirect: "follow" });
  if (!response.ok || !response.body) {
    throw new Error(`${url} answered ${response.status}`);
  }
  await pipeline(Readable.fromWeb(response.body), createWriteStream(to));
}

async function ensure(folder, file) {
  const target = join(folder, file.name);
  if (await exists(target)) {
    const have = await sha256Of(target);
    if (have === file.sha256) {
      console.log(`ok       ${file.name} (already here, hash matches)`);
      return;
    }
    throw new Error(
      `${target} exists with sha256 ${have}, expected ${file.sha256}. Delete it and run again.`,
    );
  }
  const part = `${target}.part`;
  console.log(`fetching ${file.name} (${file.bytes} bytes)`);
  try {
    await download(file.url, part);
    const got = await sha256Of(part);
    if (got !== file.sha256) {
      throw new Error(
        `${file.name}: sha256 ${got} does not match the pinned ${file.sha256}`,
      );
    }
    await rename(part, target);
  } catch (error) {
    await rm(part, { force: true });
    throw error;
  }
  console.log(`ok       ${file.name} (downloaded, hash matches)`);
}

async function main() {
  const [arg, ...rest] = process.argv.slice(2);
  if (!arg || rest.length > 0) {
    console.error("usage: node scripts/fetch-test-models.mjs <folder>");
    process.exit(2);
  }
  const folder = resolve(arg);
  await mkdir(folder, { recursive: true });
  for (const file of FILES) {
    await ensure(folder, file);
  }
  console.log(`ready: BRUHA_TEST_MODEL_DIR=${folder}`);
}

main().catch((error) => {
  console.error(`error: ${error.message}`);
  process.exit(1);
});
