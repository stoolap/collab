const [major, minor] = process.versions.node.split('.').map(Number);
if (!((major === 22 && minor >= 12) || major === 24 || major >= 26)) {
  console.error('Web builds need Node.js 22.12+, 24.x, or 26 and later.');
  process.exit(1);
}
