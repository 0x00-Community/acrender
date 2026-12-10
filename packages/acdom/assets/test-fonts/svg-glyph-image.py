import sys
from fontTools.fontBuilder import FontBuilder
from fontTools.pens.ttGlyphPen import TTGlyphPen

out = sys.argv[1]
marker = "/tmp/j8probe/acdom-svg-glyph-marker.png"
fb = FontBuilder(1000, isTTF=True)
fb.setupGlyphOrder([".notdef", "A"])
fb.setupCharacterMap({0x41: "A"})
def square():
    pen = TTGlyphPen(None)
    pen.moveTo((100, 0)); pen.lineTo((100, 700)); pen.lineTo((600, 700)); pen.lineTo((600, 0)); pen.closePath()
    return pen.glyph()
fb.setupGlyf({".notdef": TTGlyphPen(None).glyph(), "A": square()})
fb.setupHorizontalMetrics({".notdef": (500, 0), "A": (700, 100)})
fb.setupHorizontalHeader(ascent=800, descent=-200)
fb.setupNameTable({"familyName": "AcdeSvgGlyphProbe", "styleName": "Regular", "uniqueFontIdentifier": "AcdeSvgGlyphProbe-Regular", "fullName": "AcdeSvgGlyphProbe Regular", "psName": "AcdeSvgGlyphProbe-Regular"})
fb.setupOS2(sTypoAscender=800, sTypoDescender=-200, usWinAscent=800, usWinDescent=200)
fb.setupPost()
doc = ('<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink">'
       f'<g id="glyph1"><image x="0" y="-700" width="700" height="700" href="{marker}" xlink:href="{marker}"/></g></svg>')
from fontTools.ttLib import newTable
svg = newTable("SVG ")
svg.docList = [(doc, 1, 1)]
fb.font["SVG "] = svg
fb.save(out)
