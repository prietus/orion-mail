//! Finds the verification code of a "your code is 123456" message, so it can
//! be handed to the clipboard without opening the mail.
//!
//! Deliberately conservative: a wrong guess puts a random number in the
//! clipboard. A code is only reported when the message talks about
//! verification (a context word) and the candidate sits next to a word like
//! "code" or "PIN".

/// How much of the body is looked at: these messages say it at the top.
const BODY_CHARS: usize = 4000;
/// A code is at most this far after its keyword ("Your code is:\n\n 123456")…
const AFTER: usize = 90;
/// …or this far before it ("123456 is your code").
const BEFORE: usize = 30;

/// Words that name the code. Compared without accents, in lower case.
const KEYWORDS: &[&str] = &[
    "code", "codigo", "codice", "otp", "passcode", "pin", "clave", "token", "contrasena", "password", "kode", "kod",
];

/// Words that say the message is about signing in or confirming something.
const CONTEXT: &[&str] = &[
    "verif", "secur", "segur", "sicher", "otp", "one-time", "one time", "un solo uso", "unico", "temporal", "temporary",
    "passcode", "login", "log in", "sign in", "sign-in", "signing in", "iniciar sesion", "inicio de sesion", "acceso",
    "access", "autent", "authent", "2fa", "two-factor", "two-step", "dos pasos", "doble factor", "expire",
    "caduc", "valido durante", "valid for", "bestatig",
];

/// The verification code in a message with that subject and text, if it is
/// clearly one. Digits come back without the spaces or hyphens they may be
/// written with ("123 456" → "123456").
pub fn verification_code(subject: &str, body: &str) -> Option<String> {
    let subject = normalise(subject);
    let body: Vec<char> = normalise(body).into_iter().take(BODY_CHARS).collect();
    let about_it = CONTEXT.iter().any(|w| contains(&subject, w) || contains(&body, w));
    if !about_it {
        return None;
    }
    // The subject is the sender's own summary: trust it first.
    best(&subject).or_else(|| best(&body))
}

/// Lower case, without accents, one char per char (positions are kept).
fn normalise(text: &str) -> Vec<char> {
    text.chars()
        .map(|c| match c.to_lowercase().next().unwrap_or(c) {
            'á' | 'à' | 'ä' | 'â' => 'a',
            'é' | 'è' | 'ë' | 'ê' => 'e',
            'í' | 'ì' | 'ï' | 'î' => 'i',
            'ó' | 'ò' | 'ö' | 'ô' => 'o',
            'ú' | 'ù' | 'ü' | 'û' => 'u',
            'ñ' => 'n',
            // Kept apart from lower-case letters: a code is written in capitals.
            _ if c.is_ascii_uppercase() => c,
            l => l,
        })
        .collect()
}

fn lower(c: char) -> char {
    c.to_ascii_lowercase()
}

fn contains(text: &[char], word: &str) -> bool {
    find_all(text, word, false).next().is_some()
}

/// Positions (start, end) of `word` in `text`; `whole`: only as a whole word.
fn find_all<'a>(text: &'a [char], word: &'a str, whole: bool) -> impl Iterator<Item = (usize, usize)> + 'a {
    let w: Vec<char> = word.chars().collect();
    (0..text.len().saturating_sub(w.len().saturating_sub(1))).filter_map(move |i| {
        let end = i + w.len();
        if end > text.len() || !text[i..end].iter().zip(&w).all(|(a, b)| lower(*a) == *b) {
            return None;
        }
        let boundary = |c: Option<&char>| c.is_none_or(|c| !c.is_alphanumeric());
        (!whole || (boundary(i.checked_sub(1).and_then(|p| text.get(p))) && boundary(text.get(end)))).then_some((i, end))
    })
}

struct Candidate {
    start: usize,
    end: usize,
    code: String,
}

/// The candidate closest to a keyword, if any is close enough.
fn best(text: &[char]) -> Option<String> {
    let keywords: Vec<(usize, usize)> = KEYWORDS.iter().flat_map(|k| find_all(text, k, true)).collect();
    if keywords.is_empty() {
        return None;
    }
    candidates(text)
        .into_iter()
        .filter_map(|c| {
            let distance = keywords
                .iter()
                .filter_map(|&(ks, ke)| {
                    if ke <= c.start {
                        // Nothing that ends the sentence twice in between.
                        let gap = &text[ke..c.start];
                        (gap.len() <= AFTER && gap.iter().filter(|ch| **ch == '.').count() <= 1).then_some(gap.len())
                    } else if ks >= c.end {
                        let gap = &text[c.end..ks];
                        // Before its keyword only as "123456 is your code".
                        (gap.len() <= BEFORE && !gap.iter().any(|ch| matches!(ch, '.' | '\n'))).then_some(gap.len() + AFTER)
                    } else {
                        None
                    }
                })
                .min()?;
            Some((distance, c))
        })
        .min_by_key(|(distance, c)| (*distance, c.start))
        .map(|(_, c)| c.code)
}

/// Everything shaped like a code: 4–8 digits (also as "123 456" or
/// "123-456"), or 5–8 capitals and digits mixed ("Q7XKP2").
fn candidates(text: &[char]) -> Vec<Candidate> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < text.len() {
        let is_token = |c: char| c.is_ascii_digit() || c.is_ascii_uppercase();
        if !is_token(text[i]) || (i > 0 && text[i - 1].is_alphanumeric()) {
            i += 1;
            continue;
        }
        let start = i;
        while i < text.len() && is_token(text[i]) {
            i += 1;
        }
        let mut end = i;
        let mut code: String = text[start..end].iter().collect();
        let digits = |s: &str| s.chars().all(|c| c.is_ascii_digit());
        // "123 456" / "123-456": two equal groups of digits.
        if digits(&code) && (code.len() == 3 || code.len() == 4) && end + code.len() < text.len() + 1 && matches!(text.get(end), Some(' ' | '-')) {
            let second: String = text[end + 1..].iter().take_while(|c| c.is_ascii_digit()).collect();
            if second.len() == code.len() {
                end += 1 + second.len();
                code.push_str(&second);
                i = end;
            }
        }
        // Not part of something longer: a word, a number, a date, a price.
        let before = start.checked_sub(1).map(|p| text[p]);
        let after = text.get(end).copied();
        let after2 = text.get(end + 1).copied();
        let glued_before = matches!(before, Some('/' | ':' | '.' | ',' | '-' | '+' | '#' | '$' | '€' | '£' | '@' | '=' | '_'));
        let glued_after = after.is_some_and(|c| c.is_alphanumeric() || matches!(c, '%' | '€' | '$' | '£' | '@' | '/' | '_'))
            || (matches!(after, Some('.' | ',' | ':' | '-')) && after2.is_some_and(|c| c.is_alphanumeric()));
        if glued_before || glued_after {
            continue;
        }
        let ok = if digits(&code) {
            let year = code.len() == 4 && (code.starts_with("19") || code.starts_with("20"));
            (4..=8).contains(&code.len()) && !year
        } else {
            let (n, l) = (code.chars().filter(char::is_ascii_digit).count(), code.chars().filter(char::is_ascii_uppercase).count());
            (5..=8).contains(&code.len()) && n >= 1 && l >= 1
        };
        if ok {
            out.push(Candidate { start, end, code });
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::verification_code as code;

    #[test]
    fn finds_codes() {
        let some = |s: &str| Some(s.to_string());
        assert_eq!(code("Your verification code", "Hi,\n\nYour verification code is:\n\n  482913\n\nIt expires in 10 minutes."), some("482913"));
        assert_eq!(code("482913 is your GitHub verification code", ""), some("482913"));
        assert_eq!(code("Código de verificación", "Tu código de verificación es 0931. Caduca en 5 minutos."), some("0931"));
        assert_eq!(code("Inicio de sesión", "Usa esta clave para iniciar sesión: 77120345"), some("77120345"));
        assert_eq!(code("Sign in to Example", "Enter this code to sign in: 123 456\nIf this was not you, ignore it."), some("123456"));
        assert_eq!(code("Security alert", "Your security code: 123-456."), some("123456"));
        assert_eq!(code("Your Steam login", "Here is the code you need to login:\n\nQ7XKP\n"), some("Q7XKP"));
        assert_eq!(code("Microsoft account security code", "Security code: 1234567\nOnly enter this code on an official site."), some("1234567"));
        assert_eq!(code("Tu PIN de acceso", "Tu PIN temporal es 4821."), some("4821"));
        // The one next to the keyword, not the first number around.
        assert_eq!(code("Confirm your address", "Request 88231 from 10.0.0.12 at 12:45.\nVerification code: 665201\nOrder 99887766 is unrelated."), some("665201"));
        // HTML laid out as text often puts the code on its own line, far below.
        assert_eq!(code("One-time password", "Your one-time password\n\n\n      904417\n\nValid for 15 minutes."), some("904417"));
    }

    #[test]
    fn leaves_the_rest_alone() {
        assert_eq!(code("Winter sale 2026", "Use promo code SAVE20 for 20% off until 31/12/2026. Call 912345678."), None, "no verification context");
        assert_eq!(code("Your order is confirmed", "Order #12345678 confirmed. Total: 1234 €. Postal code 28001 Madrid."), None);
        assert_eq!(code("Security update", "We updated our security policy on 2026-11-02. Read more at example.org/1234567."), None, "no code keyword next to a number");
        assert_eq!(code("Verify your email", "Click the button to verify your address. This link expires in 24 hours."), None);
        assert_eq!(code("Invoice 20261201", "Your access to the portal: invoice 20261201, amount 150,00 EUR."), None);
        assert_eq!(code("Login from a new device", "We noticed a login in 2026 from Madrid. Code of conduct applies."), None, "a year is not a code");
        assert_eq!(code("", ""), None);
        assert_eq!(code("Verification code", "Your code is 123456789012."), None, "too long: an id, not a code");
    }
}
