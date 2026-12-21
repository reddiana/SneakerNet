//! argparse 와 같은 규칙의 작은 명령줄 해석기: `--긴이름 값`, `--긴이름=값`, `-x 값`, `-x값`,
//! 긴 이름은 겹치지 않는 앞부분만 적어도 된다 (`--pass`).

use std::collections::HashMap;

pub struct Opt {
    pub long: &'static str,
    pub short: Option<char>,
    pub value: Option<&'static str>, // 값을 받으면 그 이름(METAVAR), 아니면 플래그
    pub many: bool, // 값을 여러 개 받는다 (argparse 의 nargs="+")
    pub append: bool, // 여러 번 적으면 모두 모은다 (argparse 의 action="append")
    pub help: &'static str,
}

pub const fn flag(long: &'static str, short: Option<char>, help: &'static str) -> Opt {
    Opt { long, short, value: None, many: false, append: false, help }
}

pub const fn opt(long: &'static str, short: Option<char>, metavar: &'static str, help: &'static str) -> Opt {
    Opt { long, short, value: Some(metavar), many: false, append: false, help }
}

pub const fn opt_many(long: &'static str, metavar: &'static str, help: &'static str) -> Opt {
    Opt { long, short: None, value: Some(metavar), many: true, append: false, help }
}

pub const fn opt_append(long: &'static str, short: Option<char>, metavar: &'static str, help: &'static str) -> Opt {
    Opt { long, short, value: Some(metavar), many: false, append: true, help }
}

#[derive(Default, Debug)]
pub struct Parsed {
    values: HashMap<&'static str, Vec<String>>,
    flags: Vec<&'static str>,
}

impl Parsed {
    pub fn get(&self, long: &str) -> Option<&str> {
        self.values.get(long).and_then(|v| v.first()).map(String::as_str)
    }
    pub fn all(&self, long: &str) -> &[String] {
        self.values.get(long).map(Vec::as_slice).unwrap_or_default()
    }
    pub fn flag(&self, long: &str) -> bool {
        self.flags.contains(&long)
    }
}

pub struct UsageError(pub String);

fn find_long<'a>(opts: &'a [Opt], name: &str) -> Result<&'a Opt, UsageError> {
    if let Some(o) = opts.iter().find(|o| o.long == name) {
        return Ok(o);
    }
    let hits: Vec<&Opt> = opts.iter().filter(|o| o.long.starts_with(name)).collect();
    match hits.as_slice() {
        [one] => Ok(one),
        [] => Err(UsageError(format!("unrecognized arguments: --{name}"))),
        many => Err(UsageError(format!(
            "ambiguous option: --{name} could match {}",
            many.iter().map(|o| format!("--{}", o.long)).collect::<Vec<_>>().join(", ")
        ))),
    }
}

pub fn parse(opts: &[Opt], args: &[String]) -> Result<Parsed, UsageError> {
    let mut out = Parsed::default();
    let mut i = 0;
    while i < args.len() {
        let token = &args[i];
        i += 1;
        let (opt, inline): (&Opt, Option<String>) = if let Some(rest) = token.strip_prefix("--") {
            let (name, value) = match rest.split_once('=') {
                Some((n, v)) => (n, Some(v.to_string())),
                None => (rest, None),
            };
            (find_long(opts, name)?, value)
        } else if token.starts_with('-') && token.len() > 1 {
            let c = token[1..].chars().next().unwrap();
            let o = opts
                .iter()
                .find(|o| o.short == Some(c))
                .ok_or_else(|| UsageError(format!("unrecognized arguments: {token}")))?;
            let rest = &token[1 + c.len_utf8()..];
            (o, if rest.is_empty() { None } else { Some(rest.trim_start_matches('=').to_string()) })
        } else {
            return Err(UsageError(format!("unrecognized arguments: {token}")));
        };
        match opt.value {
            None => {
                if inline.is_some() {
                    return Err(UsageError(format!("argument --{}: ignored explicit argument", opt.long)));
                }
                out.flags.push(opt.long);
            }
            Some(metavar) => {
                let value = match inline {
                    Some(v) => v,
                    None if i < args.len() && !(args[i].starts_with('-') && args[i].len() > 1) => {
                        i += 1;
                        args[i - 1].clone()
                    }
                    None => return Err(UsageError(format!("argument --{}: expected one argument ({metavar})", opt.long))),
                };
                let mut values = vec![value];
                while opt.many && i < args.len() && !args[i].starts_with('-') {
                    values.push(args[i].clone());
                    i += 1;
                }
                if opt.append {
                    out.values.entry(opt.long).or_default().extend(values);
                } else {
                    out.values.insert(opt.long, values);
                }
            }
        }
    }
    Ok(out)
}

pub fn help(prog: &str, opts: &[Opt]) -> String {
    let mut s = format!("usage: {prog} [options]\n\noptions:\n  -h, --help            show this help message and exit\n");
    for o in opts {
        let mut head = String::from("  ");
        if let Some(c) = o.short {
            head += &format!("-{c}");
            if let Some(m) = o.value {
                head += &format!(" {m}");
            }
            head += ", ";
        }
        head += &format!("--{}", o.long);
        if let Some(m) = o.value {
            head += &format!(" {m}");
        }
        if head.chars().count() < 24 {
            s += &format!("{head:<24}{}\n", o.help);
        } else {
            s += &format!("{head}\n                        {}\n", o.help);
        }
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    const OPTS: &[Opt] = &[opt("password", Some('p'), "P", ""), opt_many("samples", "PATH", ""),
        opt_append("npm", None, "N", ""), flag("offline-build", None, "")];

    fn p(args: &[&str]) -> Result<Parsed, UsageError> {
        parse(OPTS, &args.iter().map(|a| a.to_string()).collect::<Vec<_>>())
    }

    #[test]
    fn like_argparse() {
        let r = p(&["--samples", "a", "b", "--off", "-ppw"]).ok().unwrap();
        assert_eq!(r.all("samples"), ["a", "b"]);
        assert!(r.flag("offline-build"));
        assert_eq!(r.get("password"), Some("pw"));
        assert_eq!(p(&["--pass=x"]).ok().unwrap().get("password"), Some("x"));
        assert_eq!(p(&["--npm", "a", "--npm", ""]).ok().unwrap().all("npm"), ["a", ""]);
        assert!(p(&["--samples"]).is_err());
        assert!(p(&["--samples", "a", "-x"]).is_err());
    }
}
