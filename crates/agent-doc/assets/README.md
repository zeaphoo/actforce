# agent-doc 内嵌字体

`agent-doc` 的 Markdown → PDF 需要中文字体。以前靠 `fc-match` 在系统里找字体文件，
现在把字体**编译进二进制**，任何机器上输出都一致，也不再依赖 fontconfig。

| 文件 | 用途 | 许可证 |
| --- | --- | --- |
| `NotoSansSC-Regular-gb2312.ttf`（3.0 MB） | 正文/标题默认字体 | SIL OFL 1.1（`LICENSE-NotoSansCJK.txt`） |
| `DroidSansFallbackFull.ttf`（4.0 MB） | 兜底字体：GB2312 之外的生僻字 | Apache-2.0（`LICENSE-DroidSansFallback.txt`） |

代码块用 PDF 内置 Courier（等宽），中文回退到上面两个字体。

## 重新生成 Noto 子集

```bash
# 1) 生成码位列表：拉丁 + 标点 + 箭头 + 全角 + GB2312 汉字
python3 - > unicode-subset.txt <<'PY'
ranges = [(0x20,0x7E),(0xA0,0xFF),(0x100,0x17F),(0x2000,0x206F),(0x2190,0x21FF),
          (0x2460,0x24FF),(0x2500,0x257F),(0x25A0,0x25FF),(0x2600,0x26FF),
          (0x3000,0x303F),(0xFE30,0xFE4F),(0xFF00,0xFFEF)]
for a, b in ranges:
    for cp in range(a, b + 1):
        print(f"U+{cp:04X}")
for hi in range(0xB0, 0xF8):
    for lo in range(0xA1, 0xFF):
        try:
            ch = bytes([hi, lo]).decode("gb2312")
        except Exception:
            continue
        print(f"U+{ord(ch):04X}")
PY

# 2) 从系统 Noto Sans CJK 的 SC 字面（TTC face 2）切子集
pyftsubset /usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc \
  --font-number=2 \
  --output-file=crates/agent-doc/assets/NotoSansSC-Regular-gb2312.ttf \
  --unicodes-file=unicode-subset.txt \
  --layout-features='*' --no-hinting --desubroutinize
```

需要更大字符覆盖时，把 GB2312 的循环换成 `U+3400–U+4DBF` + `U+4E00–U+9FFF`
（约 12 MB），或直接依赖 `DroidSansFallbackFull.ttf` 兜底。
