const fs = require("node:fs");
const path = require("node:path");

// npm 在 Unix 上把命令链接到 bin 文件。只替换已安装包里的入口，避免污染源码和 npm pack。
function installNative(root = path.resolve(__dirname, "..")) {
  const bin = path.join(root, "npm", "bin", "agent-browser-cli");
  if (process.platform === "win32" || !root.split(path.sep).includes("node_modules")) return;
  const name = "@sleepinsummer/agent-browser-cli-" + process.platform + "-" + process.arch;
  const source = require.resolve(name + "/bin/agent-browser-cli", { paths: [root] });
  const platform = require(path.join(path.dirname(source), "..", "package.json"));
  const pkg = require(path.join(root, "package.json"));
  if (platform.version !== pkg.optionalDependencies[name]) {
    throw new Error("平台包与入口版本不一致");
  }
  // 使用同目录临时文件原子替换。不能直接写 bin，包管理器可能使用硬链接共享原始文件。
  const tmp = bin + ".install-" + process.pid;
  fs.copyFileSync(source, tmp, fs.constants.COPYFILE_EXCL | fs.constants.COPYFILE_FICLONE);
  try {
    fs.chmodSync(tmp, 0o755);
    fs.renameSync(tmp, bin);
  } finally {
    if (fs.existsSync(tmp)) fs.unlinkSync(tmp);
  }
}

if (require.main === module) {
  try {
    installNative();
  } catch (error) {
    console.warn("[agent-browser-cli] 未启用原生入口，保留兼容启动器:", error.message);
  }
}
module.exports = { installNative };
