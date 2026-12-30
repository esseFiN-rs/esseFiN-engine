//! Counts put into words, for the lines under a heading.

/// A whole number with commas between thousands.
pub fn thousands(n: usize) -> String {
    let text = n.to_string();
    let mut digits = String::new();
    for (i, ch) in text.chars().enumerate() {
        if i > 0 && (text.len() - i) % 3 == 0 {
            digits.push(',');
        }
        digits.push(ch);
    }
    digits
}

/// `n` of `noun`: "1 track", "2,000 tracks".
pub fn plural(n: usize, noun: &str) -> String {
    let digits = thousands(n);
    if n == 1 { format!("{digits} {noun}") } else { format!("{digits} {noun}s") }
}
