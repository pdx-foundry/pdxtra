package pdxtra;

import com.intellij.lang.PsiBuilder;
import com.intellij.lang.PsiBuilder.Marker;
import com.intellij.lang.WhitespacesBinders;
import com.intellij.psi.tree.IElementType;
import java.util.ArrayDeque;
import java.util.Deque;

import static pdxtra.PdxLexer.*;
import static pdxtra.PdxParser.*;

/** Parse script structure without requiring a running server or a complete document. */
final class ScriptParser {
    private final PsiBuilder b;
    private final boolean augmented;
    private final Deque<Body> bodies = new ArrayDeque<>();
    private final Signatures signatures;

    ScriptParser(PsiBuilder builder, boolean augmented) {
        b = builder;
        this.augmented = augmented;
        signatures = new Signatures(builder, this);
    }

    void parse() {
        while (!b.eof()) item();
        while (!bodies.isEmpty()) finish(false);
    }

    // Signatures occur only at the root. A block default can use the normal
    // item grammar without recursively parsing more signatures.
    void blockDefault() {
        open(null, null, null, -1);
        while (!bodies.isEmpty() && !b.eof()) item();
        while (!bodies.isEmpty()) finish(false);
    }

    private void item() {
        var token = b.getTokenType();
        if (token == CLOSE && !bodies.isEmpty() && !bodies.peek().region()) {
            finish(true);
        } else if (token == RB && !bodies.isEmpty() && bodies.peek().region()) {
            finish(true);
        } else if (token == LB && b.rawLookup(1) == LB) {
            region();
        } else if (token == OPEN) {
            open(null, null, null, -1);
        } else if (token == MATH_OPEN) {
            math();
        } else if (token == STRING || WORD_PARTS.contains(token)) {
            entry();
        } else {
            malformed();
        }
    }

    private void entry() {
        int keyStart = b.getCurrentOffset();
        int width = wordWidth(0);
        int afterKey = skipTrivia(width);
        var next = b.rawLookup(afterKey);
        boolean word = b.getTokenType() != STRING;
        if (augmented && bodies.isEmpty() && width == 1 && signatures.startsFunction()) {
            var start = b.mark();
            if (signatures.parse()) {
                if (b.getTokenType() == OPEN) open(start, FUNCTION, null, keyStart);
                else start.done(FUNCTION);
                return;
            }
            start.rollbackTo();
        }

        boolean cast = augmented && word && b.rawLookup(width - 1) != COLON && castAt(afterKey);
        boolean marker = augmented && word && markerAt(width, afterKey);
        if (!cast && !marker && !OPERATORS.contains(next) && !operatorlessBlock(afterKey)) {
            scalar(width);
            return;
        }

        var start = b.mark();
        var key = b.mark();
        scalar(marker ? width - 1 : width);
        key.done(KEY);
        if (marker) {
            var tag = b.mark();
            b.advanceLexer();
            if (WORD_PARTS.contains(b.getTokenType())) advance(wordWidth(0));
            tag.done(MARKER);
        } else if (cast) {
            var scope = b.mark();
            b.advanceLexer();
            if (b.getTokenType() != EQ) b.advanceLexer();
            scope.done(CAST);
        }

        if (OPERATORS.contains(b.getTokenType())) b.advanceLexer();
        value(start, keyStart);
    }

    private void value(Marker entry, int keyStart) {
        var token = b.getTokenType();
        if (token == OPEN) {
            open(entry, ENTRY, null, keyStart);
            return;
        }

        // A pending value owns its entire word, even a trailing colon.
        int width = wordWidth(0);
        int after = skipTrivia(width);
        if (token == MATH_OPEN) {
            math();
        } else if (width == 0 || OPERATORS.contains(b.rawLookup(after))) {
            // Do not swallow the next assignment when the value is missing.
            entry.collapse(INCOMPLETE);
            invalidRegion();
            return;
        } else if (token != STRING && b.rawLookup(after) == OPEN && sameLine(after)) {
            var header = b.mark();
            scalar(width);
            open(entry, ENTRY, header, keyStart);
            return;
        } else {
            scalar(width);
        }
        entry.done(ENTRY);
    }

    private boolean markerAt(int width, int next) {
        if (width < 2 || width == next || b.rawLookup(width - 1) != COLON || b.rawLookup(width - 2) == COLON) {
            return false;
        }
        if (b.rawLookup(next) == EQ) return true;
        if (!WORD_PARTS.contains(b.rawLookup(next))) return false;
        var following = b.rawLookup(skipTrivia(next + wordWidth(next)));
        return following == EQ || following == OPEN;
    }

    private boolean castAt(int at) {
        if (b.rawLookup(at) != KEYWORD || !text(at).equals("as")) return false;
        int name = skipTrivia(at + 1);
        int eq = name;
        if (b.rawLookup(name) != EQ) {
            if (!WORD_PARTS.contains(b.rawLookup(name)) || !Signatures.isName(text(name))) return false;
            eq = skipTrivia(name + 1);
        }
        return b.rawLookup(eq) == EQ && b.rawLookup(skipTrivia(eq + 1)) == OPEN;
    }

    private boolean operatorlessBlock(int at) {
        if (b.rawLookup(at) != OPEN || !sameLine(at)) return false;
        if (bodies.isEmpty()) return true;
        int key = skipTrivia(at + 1);
        int width = wordWidth(key);
        return width > 0 && OPERATORS.contains(b.rawLookup(skipTrivia(key + width)));
    }

    private boolean sameLine(int at) {
        var text = b.getOriginalText();
        int end = b.rawTokenTypeStart(at);
        for (int i = b.getCurrentOffset(); i < end; i++) {
            if (text.charAt(i) == '\n') return false;
        }
        return true;
    }

    // The lexer exposes punctuation separately for brace matching and
    // signatures. Outside signatures 'check()', 'a:b' and 'a,b' are one scalar.
    int wordWidth(int at) {
        if (b.rawLookup(at) == STRING) return 1;
        int end = at;
        while (WORD_PARTS.contains(b.rawLookup(end))) end++;
        return end - at;
    }

    int skipTrivia(int at) {
        while (TRIVIA.contains(b.rawLookup(at))) at++;
        return at;
    }

    private String text(int at) {
        return b.getOriginalText().subSequence(b.rawTokenTypeStart(at), b.rawTokenTypeStart(at + 1)).toString();
    }

    void math() {
        int width = b.rawLookup(1) == MATH_BODY ? 2 : 1;
        if (b.rawLookup(width) == MATH_CLOSE) width++;
        scalar(width);
    }

    void scalar(int width) {
        var scalar = b.mark();
        advance(width);
        scalar.done(SCALAR);
    }

    private void advance(int count) {
        for (int i = 0; i < count; i++) b.advanceLexer();
    }

    // Keep nesting off the Java call stack, including while a user pastes a deep block.
    private static final class Body {
        final Marker body;
        final Marker owner;
        final IElementType ownerKind;
        final Marker header;
        final int keyStart;
        Marker sibling;
        boolean raw;

        Body(Marker body, Marker owner, IElementType ownerKind, Marker header, int keyStart) {
            this.body = body;
            this.owner = owner;
            this.ownerKind = ownerKind;
            this.header = header;
            this.keyStart = keyStart;
        }

        boolean region() { return ownerKind == REGION; }
    }

    private void open(Marker owner, IElementType kind, Marker header, int keyStart) {
        var parent = bodies.peek();
        if (parent != null && parent.keyStart >= 0 && parent.sibling == null && keyStart >= 0
                && header == null && aligned(parent.keyStart, keyStart)) {
            parent.sibling = owner;
        }
        bodies.push(new Body(b.mark(), owner, kind, header, keyStart));
        b.advanceLexer();
    }

    private void region() {
        var region = b.mark();
        advance(2);
        if (b.getTokenType() == BANG) b.advanceLexer();
        if (WORD_PARTS.contains(b.getTokenType())) advance(wordWidth(0));
        if (b.getTokenType() != RB) {
            region.done(INCOMPLETE);
            return;
        }
        b.advanceLexer();
        bodies.push(new Body(region, null, REGION, null, -1));
    }

    private void finish(boolean closed) {
        var current = bodies.pop();
        if (closed) b.advanceLexer();
        if (current.region()) {
            if (current.raw) current.body.collapse(RAW_REGION);
            else current.body.done(REGION);
            return;
        }
        // Like the compiler, infer a missing close from alignment only at EOF.
        complete(current.body, BLOCK, current.sibling, closed);
        if (current.header != null) complete(current.header, HEADED_BLOCK, current.sibling, closed);
        if (current.owner != null) complete(current.owner, current.ownerKind, current.sibling, closed);
    }

    private static void complete(Marker start, IElementType type, Marker sibling, boolean closed) {
        if (!closed && sibling != null) start.doneBefore(type, sibling);
        else start.done(type);
        if (!closed) start.setCustomEdgeTokenBinders(null, WhitespacesBinders.GREEDY_RIGHT_BINDER);
    }

    private boolean aligned(int parent, int next) {
        var text = b.getOriginalText();
        while (next > 0) {
            char before = text.charAt(next - 1);
            if (before == '\n') return parent == 0 || text.charAt(parent - 1) == '\n';
            if (before != ' ' && before != '\t') return false;
            if (parent == 0 || text.charAt(parent - 1) != before) return false;
            parent--;
            next--;
        }
        return false;
    }

    private void malformed() {
        var error = b.mark();
        b.advanceLexer();
        error.done(INCOMPLETE);
        invalidRegion();
    }

    private void invalidRegion() {
        for (var body : bodies) {
            if (body.region()) {
                body.raw = true;
                return;
            }
        }
    }
}
