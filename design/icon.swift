// Muse Club — macOS 应用图标生成脚本（可复跑）
//
// 用法：
//   swift design/icon.swift
//
// 流程：CoreGraphics/AppKit 画 1024×1024 母版 PNG → sips 缩放出 iconset 全尺寸
// → iconutil 打 icon.icns。不依赖 Pillow / Python。
//
// 美术规格（design/DESIGN.md 为视觉真源，本脚本不许自由发挥）：
//   - 1024×1024 画布；圆角方形圆角半径 230px，填充 #0B0B0C；方形之外完全透明
//   - 正中白色几何单字「MC」，#EEF0F4，Helvetica Neue Bold，字距收紧
//   - 右下 96×96 实心方块 #C6FF3D，不圆角、无发光；距右 / 下各 150px
//   - 无渐变、无玻璃拟态、无阴影、无高光、无装饰插画、无 emoji、无图形化字标、无大圆角

import AppKit
import CoreGraphics
import CoreText
import Foundation

// MARK: - 常量

let canvasSize: CGFloat = 1024
let cornerRadius: CGFloat = 230

let darkColor = CGColor(red: 0x0B / 255, green: 0x0B / 255, blue: 0x0C / 255, alpha: 1)
let glyphColor = CGColor(red: 0xEE / 255, green: 0xF0 / 255, blue: 0xF4 / 255, alpha: 1)
let accentColor = CGColor(red: 0xC6 / 255, green: 0xFF / 255, blue: 0x3D / 255, alpha: 1)

let accentSide: CGFloat = 96
let accentInset: CGFloat = 150

// 脚本所在目录（design/），仓库根为其父目录
let scriptDir = URL(fileURLWithPath: #filePath).deletingLastPathComponent()
let repoRoot = scriptDir.deletingLastPathComponent()
let iconsDir = repoRoot.appendingPathComponent("src-tauri/icons", isDirectory: true)

func log(_ message: String) {
  let data = message.data(using: .utf8) ?? Data()
  FileHandle.standardError.write(data)
}

// MARK: - 渲染母版

func renderMasterImage() -> NSImage {
  let img = NSImage(size: NSSize(width: canvasSize, height: canvasSize))
  img.lockFocus()
  defer { img.unlockFocus() }

  guard let ctx = NSGraphicsContext.current?.cgContext else {
    fatalError("取不到 CGContext")
  }
  ctx.clear(CGRect(x: 0, y: 0, width: canvasSize, height: canvasSize))

  // 近黑圆角方形（squircle 近似）
  let darkRect = CGRect(x: 0, y: 0, width: canvasSize, height: canvasSize)
  let darkPath = CGPath(
    roundedRect: darkRect,
    cornerWidth: cornerRadius,
    cornerHeight: cornerRadius,
    transform: nil
  )
  ctx.setFillColor(darkColor)
  ctx.addPath(darkPath)
  ctx.fillPath()

  // 右下荧光绿实心方块（不圆角、无发光）；坐标为左下原点
  let accentRect = CGRect(
    x: canvasSize - accentInset - accentSide,
    y: accentInset,
    width: accentSide,
    height: accentSide
  )
  ctx.setFillColor(accentColor)
  ctx.fill(accentRect)

  // 正中「MC」几何单字（CoreText 基线定位，保证视觉居中）
  let glyph = "MC"
  let fontNames = ["Helvetica Neue Bold", "Helvetica Bold", "SF Pro Display Bold"]
  let baseFontSize: CGFloat = 400
  var font: NSFont?
  for name in fontNames {
    if let f = NSFont(name: name, size: baseFontSize) {
      font = f
      break
    }
  }
  if font == nil { font = NSFont.boldSystemFont(ofSize: baseFontSize) }

  // 字距收紧：约 -3%（400pt × 0.03 ≈ -12pt），落在 -2%～-4% 区间
  let kern: CGFloat = -12
  let attrs: [NSAttributedString.Key: Any] = [
    .font: font!,
    .foregroundColor: NSColor(cgColor: glyphColor) as Any,
    .kern: kern,
  ]
  let attr = NSAttributedString(string: glyph, attributes: attrs)
  let line = CTLineCreateWithAttributedString(attr)

  var ascent: CGFloat = 0
  var descent: CGFloat = 0
  var leading: CGFloat = 0
  let lineWidth = CTLineGetTypographicBounds(line, &ascent, &descent, &leading)

  // 视觉中心对齐：字形中点 = 画布中心；经验修正水平侧 bearing 差与垂直基线差
  let centerY = canvasSize / 2
  let baselineY = centerY - (ascent - descent) / 2 + 8
  let x = (canvasSize - CGFloat(lineWidth)) / 2 - 12
  ctx.textPosition = CGPoint(x: x, y: baselineY)
  CTLineDraw(line, ctx)

  log(
    "glyph: w=\(Int(lineWidth)) ascent=\(Int(ascent)) descent=\(Int(descent)) " +
      "font=\(font!.fontName)\n"
  )
  return img
}

// MARK: - PNG 落盘（sRGB 位图，避免继承显示器的 P3 描述文件）

func writePNG(_ image: NSImage, to url: URL) throws {
  guard let rep = NSBitmapImageRep(
    bitmapDataPlanes: nil,
    pixelsWide: Int(canvasSize),
    pixelsHigh: Int(canvasSize),
    bitsPerSample: 8,
    samplesPerPixel: 4,
    hasAlpha: true,
    isPlanar: false,
    colorSpaceName: .calibratedRGB,
    bytesPerRow: 0,
    bitsPerPixel: 0
  ) else {
    throw NSError(
      domain: "icon.swift",
      code: 1,
      userInfo: [NSLocalizedDescriptionKey: "取不到位图"]
    )
  }
  NSGraphicsContext.saveGraphicsState()
  defer { NSGraphicsContext.restoreGraphicsState() }
  guard let ctx = NSGraphicsContext(bitmapImageRep: rep) else {
    throw NSError(
      domain: "icon.swift",
      code: 1,
      userInfo: [NSLocalizedDescriptionKey: "取不到位图上下文"]
    )
  }
  NSGraphicsContext.current = ctx
  image.draw(
    in: NSRect(x: 0, y: 0, width: canvasSize, height: canvasSize),
    from: .zero,
    operation: .sourceOver,
    fraction: 1
  )

  guard let png = rep.representation(using: .png, properties: [:]) else {
    throw NSError(
      domain: "icon.swift",
      code: 2,
      userInfo: [NSLocalizedDescriptionKey: "PNG 编码失败"]
    )
  }
  try png.write(to: url)
}

// MARK: - 外部命令（sips / iconutil）

func run(command: String, arguments: [String]) throws {
  let proc = Process()
  proc.executableURL = URL(fileURLWithPath: command)
  proc.arguments = arguments
  let out = Pipe()
  let err = Pipe()
  proc.standardOutput = out
  proc.standardError = err
  try proc.run()
  proc.waitUntilExit()
  if proc.terminationStatus != 0 {
    let msg = String(
      data: err.fileHandleForReading.readDataToEndOfFile(),
      encoding: .utf8
    ) ?? ""
    throw NSError(
      domain: "icon.swift",
      code: Int(proc.terminationStatus),
      userInfo: [NSLocalizedDescriptionKey: "\(command) 失败: \(msg)"]
    )
  }
}

// iconset 必备尺寸：文件名 → 像素边长
let iconsetEntries: [(name: String, size: Int)] = [
  ("16x16.png", 16),
  ("16x16@2x.png", 32),
  ("32x32.png", 32),
  ("32x32@2x.png", 64),
  ("64x64.png", 64),
  ("64x64@2x.png", 128),
  ("128x128.png", 128),
  ("128x128@2x.png", 256),
  ("256x256.png", 256),
  ("256x256@2x.png", 512),
  ("512x512.png", 512),
  ("512x512@2x.png", 1024),
]

// MARK: - 主流程

do {
  try FileManager.default.createDirectory(
    at: iconsDir,
    withIntermediateDirectories: true
  )

  let master = renderMasterImage()

  // 1024 母版（tauri.conf.json 引用 icon.png）
  let masterURL = iconsDir.appendingPathComponent("icon.png")
  try writePNG(master, to: masterURL)

  // 1024 预览（/tmp，不入仓库）
  let previewURL = URL(fileURLWithPath: "/tmp/icon-preview.png")
  try writePNG(master, to: previewURL)

  // 组装 iconset 到 /tmp
  let iconsetURL = URL(fileURLWithPath: "/tmp/muse-club.iconset", isDirectory: true)
  try? FileManager.default.removeItem(at: iconsetURL)
  try FileManager.default.createDirectory(
    at: iconsetURL,
    withIntermediateDirectories: true
  )

  for entry in iconsetEntries {
    // 本机 iconutil 只认 `icon_` 前缀的 iconset 文件名（plain 名会报
    // "Failed to generate ICNS"），中间态 iconset 统一加前缀；最终 icns 不受影响。
    let outURL = iconsetURL.appendingPathComponent("icon_\(entry.name)")
    try run(
      command: "/usr/bin/sips",
      arguments: [
        "-z", "\(entry.size)", "\(entry.size)",
        masterURL.path,
        "--out", outURL.path,
      ]
    )
  }

  // 打 icns（tauri.conf.json 引用 icon.icns）
  let icnsURL = iconsDir.appendingPathComponent("icon.icns")
  try? FileManager.default.removeItem(at: icnsURL)
  try run(
    command: "/usr/bin/iconutil",
    arguments: ["-c", "icns", iconsetURL.path, "-o", icnsURL.path]
  )

  // tauri.conf.json 已引用的两个派生 PNG：32 / 128 / 128@2x
  let copies: [(name: String, size: Int)] = [
    ("32x32.png", 32),
    ("128x128.png", 128),
    ("128x128@2x.png", 256),
  ]
  for entry in copies {
    let outURL = iconsDir.appendingPathComponent(entry.name)
    try run(
      command: "/usr/bin/sips",
      arguments: [
        "-z", "\(entry.size)", "\(entry.size)",
        masterURL.path,
        "--out", outURL.path,
      ]
    )
  }

  log("图标生成完成：\(iconsDir.path)\n")
} catch {
  log("失败: \(error)\n")
  exit(1)
}
