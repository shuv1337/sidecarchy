function plainText(value, maxLen) {
  var clean = String(value == null ? "" : value)
    .replace(/(?:\r\n|[\r\n\u0085\u2028\u2029])+/g, " ")
    .replace(/[\x00-\x1f\x7f-\x9f\u061c\u200e\u200f\u202a-\u202e\u2066-\u2069]/g, "")
    .replace(/ {2,}/g, " ").trim()
  var capped = clean.slice(0, maxLen === undefined ? 200 : Math.max(0, maxLen))
  return capped.replace(/[\ud800-\udbff]$/, "")
}

// Host-owned UI text and desktop notification titles may pass through StyledText;
// keep '&' literal for readability while stripping '<' and '>'.
function hostText(value, maxLen) {
  var limit = maxLen === undefined ? 200 : Math.max(0, maxLen)
  var stripped = plainText(value, limit).replace(/[<>]/g, "").replace(/ {2,}/g, " ").trim()
  return stripped.slice(0, limit).replace(/[\ud800-\udbff]$/, "")
}

function neutralizeMarkup(value, maxLen) {
  var limit = maxLen === undefined ? 200 : maxLen
  var clean = plainText(value, limit)
  var escaped = ""
  for (var i = 0; i < clean.length; i++) {
    var ch = clean[i]
    var part = ch === "&" ? "&amp;" : ch === "<" ? "&lt;" : ch === ">" ? "&gt;" : ch
    if (escaped.length + part.length > limit) break
    escaped += part
  }
  return escaped.replace(/[\ud800-\udbff]$/, "")
}

function validateToken(value, regex, maxLen) {
  if (typeof value !== "string" || !value.length || value.length > maxLen
      || /^-/.test(value) || /[%$\s\x00-\x1f\x7f-\x9f]/.test(value)) return false
  var match = value.match(regex)
  return match !== null && match[0] === value
}

function validateBackendPath(path) {
  return validateToken(path, /^\/[A-Za-z0-9._+/-]+$/, 4096)
}

function utf8Length(value) {
  var bytes = value.length
  for (var i = 0; i < value.length; i++) {
    var code = value.charCodeAt(i)
    if (code < 0x80) continue
    if (code < 0x800) bytes++
    else if (code >= 0xd800 && code <= 0xdbff && i + 1 < value.length
             && value.charCodeAt(i + 1) >= 0xdc00 && value.charCodeAt(i + 1) <= 0xdfff) {
      bytes += 2
      i++
    } else bytes += 2
  }
  return bytes
}

function formatArgs(template, args) {
  return String(template == null ? "" : template).replace(/%([1-9])/g, function(all, num) {
    var index = Number(num) - 1
    return args && index >= 0 && index < args.length && args[index] !== undefined && args[index] !== null
      ? String(args[index]) : all
  })
}

if (typeof module !== "undefined" && module.exports)
  module.exports = { plainText, hostText, neutralizeMarkup, validateToken, validateBackendPath, utf8Length, formatArgs }
