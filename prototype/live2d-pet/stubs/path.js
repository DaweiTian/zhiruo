function join() {
  return Array.prototype.slice.call(arguments).join('/').replace(/\/+/g, '/')
}
function dirname(p) {
  const s = String(p).replace(/\\/g, '/')
  const i = s.lastIndexOf('/')
  return i >= 0 ? s.slice(0, i) : ''
}
function extname(p) {
  const s = String(p)
  const i = s.lastIndexOf('.')
  return i >= 0 ? s.slice(i) : ''
}
function basename(p, ext) {
  let s = String(p).replace(/\\/g, '/')
  const i = s.lastIndexOf('/')
  s = i >= 0 ? s.slice(i + 1) : s
  if (ext && s.endsWith(ext)) s = s.slice(0, -ext.length)
  return s
}
module.exports = { join, dirname, extname, basename, sep: '/', delimiter: ':' }
