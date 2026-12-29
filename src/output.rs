//! `println!` and its kin, for output nobody reads any more (`graphene run all | head`, a closed terminal). The standard
//! ones panic then, in the middle of a test; here the run goes on to its end and its results are saved.

macro_rules! println {
    ($($a:tt)*) => {{
        use std::io::Write as _;
        let _ = writeln!(std::io::stdout(), $($a)*);
    }};
}

macro_rules! print {
    ($($a:tt)*) => {{
        use std::io::Write as _;
        let _ = write!(std::io::stdout(), $($a)*);
    }};
}

macro_rules! eprintln {
    ($($a:tt)*) => {{
        use std::io::Write as _;
        let _ = writeln!(std::io::stderr(), $($a)*);
    }};
}
