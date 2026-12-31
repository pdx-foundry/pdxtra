package pdxtra;

import com.intellij.lexer.LexerBase;
import com.intellij.psi.TokenType;
import com.intellij.psi.tree.IElementType;
import com.intellij.psi.tree.TokenSet;
import java.util.regex.Pattern;

/**
 * Restartable at any token boundary. Punctuation inside native words is exposed
 * for brace matching. The parser joins the pieces outside a signature.
 */
final class PdxLexer extends LexerBase {
    static final IElementType OPEN = type("{"), CLOSE = type("}"), LP = type("("), RP = type(")"),
        LB = type("["), RB = type("]"), COLON = type(":"), COMMA = type(","), PIPE = type("|"),
        QUESTION = type("?"), LT = type("<"), GT = type(">"), EQ = type("="), BANG = type("!"),
        COMPARE = type("comparison"), COMMENT = type("comment"), SEMICOLON = type(";"),
        WORD = type("word"), NUMBER = type("number"), VARIABLE = type("variable"),
        STRING = type("string"), KEYWORD = type("keyword"),
        MATH_OPEN = type("@["), MATH_BODY = type("inline math"), MATH_CLOSE = type("math ]");

    static final TokenSet WORD_PARTS = TokenSet.create(WORD, NUMBER, VARIABLE, KEYWORD, LP, RP, COMMA, COLON, PIPE, QUESTION);
    static final TokenSet OPERATORS = TokenSet.create(EQ, COMPARE, LT, GT);
    static final TokenSet TRIVIA = TokenSet.create(TokenType.WHITE_SPACE, SEMICOLON, COMMENT);

    private static final Pattern NUMERIC = Pattern.compile("[+-]?(?:[0-9]+(?:\\.[0-9]+)?|\\.[0-9]+)");
    private static final int IN_MATH = 1;
    private int state;
    private int nextState;
    private CharSequence text;
    private int start;
    private int end;
    private int limit;
    private IElementType token;

    static IElementType type(String name) {
        return new IElementType(name, PdxLanguage.INSTANCE);
    }

    @Override
    public void start(CharSequence buffer, int from, int to, int initialState) {
        text = buffer;
        end = from;
        limit = to;
        nextState = initialState;
        advance();
    }

    @Override public int getState() { return state; }
    @Override public IElementType getTokenType() { return token; }
    @Override public int getTokenStart() { return start; }
    @Override public int getTokenEnd() { return end; }
    @Override public CharSequence getBufferSequence() { return text; }
    @Override public int getBufferEnd() { return limit; }

    @Override
    public void advance() {
        start = end;
        state = nextState;
        if (end == limit) token = null;
        else if (state == IN_MATH) token = math();
        else token = scan(text.charAt(end++));
    }

    private IElementType scan(char first) {
        if (space(first) || start == 0 && first == '\uFEFF') {
            while (end < limit && space(text.charAt(end))) end++;
            return TokenType.WHITE_SPACE;
        }

        return switch (first) {
            case '{' -> OPEN;
            case '}' -> CLOSE;
            case '(' -> LP;
            case ')' -> RP;
            case '[' -> LB;
            case ']' -> RB;
            case ':' -> COLON;
            case ',' -> COMMA;
            case '|' -> PIPE;
            case ';' -> SEMICOLON;
            case '?' -> take('=') ? TokenType.BAD_CHARACTER : QUESTION;
            case '=' -> EQ;
            case '!' -> take('=') ? COMPARE : BANG;
            case '<' -> take('=') ? COMPARE : LT;
            case '>' -> take('=') ? COMPARE : GT;
            case '#' -> {
                while (end < limit && text.charAt(end) != '\n') end++;
                yield COMMENT;
            }
            case '"' -> quoted();
            case '@' -> {
                take('\\');
                if (take('[')) {
                    nextState = IN_MATH;
                    yield MATH_OPEN;
                }
                yield word(first);
            }
            default -> word(first);
        };
    }

    private boolean take(char c) {
        if (end >= limit || text.charAt(end) != c) return false;
        end++;
        return true;
    }

    private static boolean space(char c) {
        return c == ' ' || c >= '\t' && c <= '\r';
    }

    // Strings and math can span lines. Only an unclosed literal recovers at the first newline.
    private IElementType quoted() {
        int lineEnd = limit;
        boolean escaped = false;
        while (end < limit) {
            char c = text.charAt(end++);
            if (lineEnd == limit && (c == '\n' || c == '\r')) lineEnd = end - 1;
            if (c == '"' && !escaped) return STRING;
            escaped = !escaped && c == '\\';
        }

        end = lineEnd;
        return STRING;
    }

    // Expose both delimiters for IDEA's standard brace matcher. The body
    // stays opaque, including any quotes, comments or braces inside it.
    private IElementType math() {
        if (take(']')) {
            nextState = 0;
            return MATH_CLOSE;
        }
        int lineEnd = limit;
        while (end < limit) {
            char c = text.charAt(end);
            if (c == ']') return MATH_BODY;
            if (lineEnd == limit && (c == '\n' || c == '\r')) lineEnd = end;
            end++;
        }
        nextState = 0;
        end = lineEnd;
        return end == start ? scan(text.charAt(end++)) : MATH_BODY;
    }

    private IElementType word(char first) {
        while (end < limit) {
            char next = text.charAt(end);
            if (space(next) || "#\"{}[](),;:=<>!|?".indexOf(next) >= 0) break;
            end++;
        }

        if (first == '$' || first == '@') return VARIABLE;
        if ((first >= '0' && first <= '9' || first == '+' || first == '-' || first == '.')
            && NUMERIC.matcher(text).region(start, end).matches()) return NUMBER;

        return switch (text.subSequence(start, end).toString()) {
            case "scripted_trigger", "scripted_effect", "module", "event_target", "as", "yes", "no" -> KEYWORD;
            default -> WORD;
        };
    }
}
