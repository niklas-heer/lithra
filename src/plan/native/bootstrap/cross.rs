//! Bridge the 32-bit bootstrap compiler to native 64-bit `TinyCC`.
//! Only the temporary compiler and its minimal runtime use these patches.
use super::{Error, Path, Tree, executable, fs, io};

const TCC: &str = "alt/tcc_27";
const FLAGS: &str = "-nostdinc -Iinclude -I../../musl/obj/include -I../../musl/arch/x86_64 \
    -I../../musl/arch/generic -I../../musl/include -D__builtin_va_list=va_list \
    -D__DEFINED_va_list -DTCC_TARGET_X86_64 -DONE_SOURCE -DCONFIG_TCC_STATIC";

fn polyfill(dir: &Path) -> io::Result<()> {
    let source = fs::read_to_string(dir.join("libc_boot4.c"))?;
    // The pinned bootstrap libc only formats ELF32 section names and knows
    // a few literal doubles. Supply ELF64 names, local labels and the high
    // words of the extra binary64 constants needed by the temporary runtime.
    let code = source
        .replace(".rel%s", ".rela%s")
        .replace("\".rel\"", "\".rela\"")
        .replace(
            "  format = a2;",
            r#"  format = a2;
  if (!strcmp("L..%u",format)) {
    strcpy(a1,"L..");
    strcat(a1,int2str(a3,10,0));
    return 0;
  }"#,
        )
        .replacen(
            "  return v;",
            r#"  if (!strcmp("0.5",a)) x[1]=0x3fe00000;
  if (!strcmp("0.25",a)) x[1]=0x3fd00000;
  if (!strcmp("0.75",a)) x[1]=0x3fe80000;
  if (!strcmp("8.0",a)) x[1]=0x40200000;
  if (!strcmp("1000000000.0",a)) x[1]=0x41cdcd65;
  return v;"#,
            1,
        );
    let code = splice(
        &code,
        "int ldexp(void)",
        "int snprintf(",
        include_str!("poly.c"),
    )?;
    fs::write(
        dir.join("poly.c"),
        splice(&code, "int strtof(void)", "int time(void)", "")?,
    )?;
    fs::write(
        dir.join("abort.c"),
        "void abort(void){exit(1);} void __assert_fail(void){abort();}\n",
    )
}

fn splice(source: &str, begin: &str, end: &str, insert: &str) -> io::Result<String> {
    let (a, b) = source
        .split_once(begin)
        .and_then(|(a, rest)| rest.split_once(end).map(|(_, b)| (a, b)))
        .ok_or_else(|| Error::other(format!("missing bootstrap pattern {begin}")))?;
    Ok(format!("{a}{insert}\n{end}{b}"))
}

impl Tree<'_> {
    fn cross(&self) -> io::Result<()> {
        let dir = self.0.join(TCC);
        polyfill(&dir)?;
        // Resolve calls directly for a static executable. Populate the GOT
        // after relocation but before TinyCC discards the relocation sections.
        let elf = dir.join("tccelf.c");
        let text = fs::read_to_string(&elf)?
            .replace(
                "gotplt_entry = gotplt_entry_type(type);",
                r"
            if (type == R_X86_64_PLT32) {
                rel->r_info = ELFW(R_INFO)(ELFW(R_SYM)(rel->r_info), R_X86_64_PC32);
                continue;
            }
            gotplt_entry = gotplt_entry_type(type);",
            )
            .replace(
                "tidy_section_headers(s1, sec_order);",
                "fill_got(s1); tidy_section_headers(s1, sec_order);",
            );
        fs::write(elf, text)?;
        for args in [
            "-I ../woody/usr/include/ -I include -DTCC_TARGET_X86_64 -DONE_SOURCE -c tcc.c -o cross.o",
            "-c poly.c -o poly.o",
            "-nostdlib -static libc_static.o poly.o libtcc1_new.o cross.o abort.c -o ../cross",
        ] {
            self.run(TCC, "../boot", args)?;
        }
        executable(&dir.join("../cross"))?;
        for (src, out) in [
            ("tcc.c", "native"),
            ("lib/va_list.c", "va"),
            ("lib/libtcc1.c", "lib64"),
        ] {
            let include = if out == "va" { "" } else { "-include stdarg.h" };
            self.run(
                TCC,
                "../cross",
                &format!("{FLAGS} {include} -c {src} -o {out}.o"),
            )?;
        }
        Ok(())
    }

    fn runtime(&self) -> io::Result<String> {
        let dir = self.0.join("musl");
        // The old register allocator cannot satisfy the four to six argument
        // syscall constraints. Supply the same Linux ABI in a separate object.
        let header = dir.join("arch/x86_64/syscall_arch.h");
        fs::write(
            &header,
            splice(
                &fs::read_to_string(&header)?,
                "static __inline long __syscall4",
                "#define VDSO_USEFUL",
                "long __syscall4(long,...), __syscall5(long,...), __syscall6(long,...);",
            )?,
        )?;
        fs::write(dir.join("sys.s"), include_str!("sys.s"))?;
        let path = dir.join("src/internal/syscall.h");
        fs::write(&path, fs::read_to_string(&path)?.replace("[static ", "["))?;
        // The bootstrap assembler parses integer immediates as 32-bit values.
        let path = dir.join("src/string/x86_64/memset.s");
        fs::write(
            &path,
            fs::read_to_string(&path)?.replace(
                "mov $0x101010101010101,%r8",
                "mov $0x1010101,%r8\n mov %r8,%rcx\n shl $32,%rcx\n or %rcx,%r8",
            ),
        )?;
        let mut objects = Vec::new();
        for src in include_str!("runtime").lines() {
            let obj = Path::new("obj").join(src).with_extension("o");
            fs::create_dir_all(
                dir.join(&obj)
                    .parent()
                    .ok_or_else(|| Error::other("missing parent"))?,
            )?;
            let flags = if Path::new(src).extension().is_some_and(|ext| ext == "s") {
                ""
            } else {
                "-nostdinc -I../alt/tcc_27/include -Iarch/x86_64 -Iarch/generic \
                    -Iobj/src/internal -Isrc/include -Isrc/internal -Iobj/include -Iinclude \
                    -D_XOPEN_SOURCE=700 -include stdarg.h -D__builtin_va_list=va_list \
                    -D__DEFINED_va_list"
            };
            let crt = if src.starts_with("crt/") { "-DCRT" } else { "" };
            self.run(
                "musl",
                "../alt/cross",
                &format!("{flags} {crt} -c {src} -o {}", obj.display()),
            )?;
            objects.push(obj.display().to_string());
        }
        Ok(objects.join(" "))
    }

    pub(super) fn bridge(&self) -> io::Result<()> {
        self.cross()?;
        let objs = self.runtime()?;
        let lib = "../alt/tcc_27/lib64.o";
        let va = "../alt/tcc_27/va.o";
        self.run(
            "musl",
            "../alt/cross",
            &format!("-nostdlib -static -o ../native {lib} ../alt/tcc_27/native.o {va} {objs}"),
        )?;
        executable(&self.0.join("native"))?;
        fs::write(
            self.0.join("tinycc/config.h"),
            "#define CONFIG_TCCDIR \"/usr/lib/tcc\"\n#define TCC_VERSION \"0.9.28rc\"\n#define CONFIG_TCC_PREDEFS 0\n",
        )?;
        self.run(
            "tinycc",
            "../native",
            &format!(
                "-nostdinc -I../alt/tcc_27/include -I../musl/obj/include -I../musl/arch/x86_64 \
                 -I../musl/arch/generic -I../musl/include -include stdarg.h \
                 -D__builtin_va_list=va_list -D__DEFINED_va_list {} -c tcc.c -o current.o",
                super::FLAGS
            ),
        )?;
        self.run(
            "musl",
            "../alt/cross",
            &format!("-nostdlib -static -o ../initial ../tinycc/current.o {lib} {va} {objs}"),
        )?;
        executable(&self.0.join("initial"))
    }
}
