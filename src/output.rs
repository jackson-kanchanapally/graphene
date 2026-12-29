//! `println!` and its kin, for output nobody reads any more (`graphene run all | head`, a closed terminal). The standard
//! ones panic then, in the middle of a test; here the run goes on to its end and its results are saved. They also keep
//! clear of the row that moves in a terminal, and `eprintln!` paints what it says there (see term.rs).

macro_rules! println {
    () => { $crate::term::print(format_args!("\n")) };
    ($($a:tt)*) => { $crate::term::print(format_args!("{}\n", format_args!($($a)*))) };
}

macro_rules! print {
    ($($a:tt)*) => { $crate::term::print(format_args!($($a)*)) };
}

macro_rules! eprintln {
    () => { $crate::term::say(format_args!("")) };
    ($($a:tt)*) => { $crate::term::say(format_args!($($a)*)) };
}
