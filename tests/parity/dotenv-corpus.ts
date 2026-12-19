// bun's own .env loading, run over a corpus: what rs/src/dotenv.rs bun_env
// must add to the environment for each set of files in the working directory.
// The records are in dotenv.json, which `cargo test` compares the Rust
// against; tests/parity/global.test.ts checks that bun still gives them
// (PARITY_WRITE_DOTENV=1 rewrites the file).
import { spawnSync } from "node:child_process";
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

/** Files written into an empty working directory (a name ending in `/` is a
 *  directory), and the environment bun starts with besides PATH and HOME. */
export type DotenvCase = { files: Record<string, string>; env?: Record<string, string> };
/** What bun added to process.env: every key it did not start with. */
export type DotenvRecord = DotenvCase & { added: Record<string, string> };

const one = (text: string, env?: Record<string, string>): DotenvCase => ({ files: { ".env": text }, ...(env ? { env } : {}) });

export const DOTENV_CASES: DotenvCase[] = [
  // Keys, separators, export.
  one("X=plain\nX2 = spaced \nexport X3=exp\n  export   X4=1\n"),
  one("X: v\nX2:v\nX3 :  w\nX4:\tt\n"),
  one("X.Y=1\nX-Y=2\n_Z=3\n9A=4\nexport=5\nexport X=6\n"),
  one("BARE\n=nokey\nX\n# X=commented\n  # X2=c\nX3=ok\n"),
  one("X=1\nX=2\n"),
  one("X=\nX2=\"\"\nX3=''\nX4=``\nX5=#c\nX6= \n"),
  // Comments and unquoted values.
  one("X=a # c\nX2=a#c\nX3=\"a\" # c\nX4=\"a\" junk\nX5='a'#c\nX6=`a` x\n"),
  one("X=a\"b\nX2=a'b\nX3=a\\b\nX4=a`b\nX5=\"unterminated\nX6='open\n"),
  one("X=a\rb\nX2=c\r\nX3=d\n"),
  one("\u{feff}X=bom\r\nX2=crlf\r\n"),
  one("X=tab\there\nX2=\t lead\nX3=trail\t \n"),
  // Quotes and escapes.
  one("X=\"a\\tb\"\nX2=\"a\\nb\"\nX3=\"a\\\\b\"\nX4=\"a\\\"b\"\nX5=\"a\\rb\"\nX6=\"a\\$b\"\n"),
  one("X='a\\nb'\nX2='a\\'b'\nX3=`a\\nb`\nX4=`a\\`b`\n"),
  one("X=\"multi\nline\"\nX2='multi\nline'\nX3=`multi\nline`\nX4=\"cr\r\nlf\"\nX5=\"lone\rcr\"\n"),
  // Expansion.
  one("X=$Y\nY=1\n", { Y: "shell" }),
  one("Y=1\nX=$Y\n", { Y: "shell" }),
  one("X=$Z\nZ=1\n"),
  one("X=$Z\nZ=$Y\n", { Y: "shell" }),
  one("X='$HOME_X'\nX2=\"${HOME_X}\"\nX3=`$HOME_X`\n", { HOME_X: "/h" }),
  one("X=${Y:-d}\nX2=${W:-d}\nX3=${W-d}\nX4=${W:-${Y}}\nX5=${W:-${V:-deep}}\nX6=${W:=d}\n", { Y: "shell" }),
  one("X=\\$Y\nX2=$$\nX3=${Y}x\nX4=$Yx\nX5=a$\nX6=$\nX7=${\nX8=${Y\nX9=$1abc\nX10=${1}\n", { Y: "shell" }),
  one("X=\"a\\$Y\"\nX2=pre${Y}post\nX3=$Y$Y\nX4=${Y}${Y}\nX5=${ Y }\nX6=${Y.Z}\n", { Y: "s" }),
  // Variables the runtime reads itself are only values here.
  one("TZ=UTC\nNO_COLOR=1\nLANG=C\nLC_ALL=C\nBUN_CONFIG_VERBOSE_FETCH=1\nNODE_OPTIONS=--x\nNODE_ENV=test\nPATH_X=1\n"),
  // Several files: which bun reads, and in what order.
  { files: { ".env": "X=env\nA=env\n", ".env.local": "X=local\nB=local\n", ".env.development": "X=dev\nC=dev\n", ".env.development.local": "X=devlocal\nD=devlocal\n" } },
  { files: { ".env": "X=env\n", ".env.local": "X=local\n", ".env.production": "X=prod\n", ".env.production.local": "X=prodlocal\n", ".env.development": "X=dev\n" }, env: { NODE_ENV: "production" } },
  { files: { ".env": "X=env\n", ".env.local": "X=local\n", ".env.test": "X=test\n", ".env.test.local": "X=testlocal\n" }, env: { NODE_ENV: "test" } },
  { files: { ".env": "X=env\n", ".env.local": "X=local\n" }, env: { NODE_ENV: "staging" } },
  { files: { ".env.local": "A=$B\nC=local\n", ".env": "B=env\nD=$C\n" } },
  { files: { ".env": "X=1\n", ".env.local/": "" } },
  { files: { ".env": "" } },
  one("X=日本語\nX2=\"ü ß\"\nX3=😀\n"),
];

/** Each case as bun 1.4 loads it, in a fresh directory. */
export function bunLoads(cases: DotenvCase[]): DotenvRecord[] {
  const probe = "const o={};for(const k of Object.keys(process.env).sort())o[k]=process.env[k];console.log(JSON.stringify(o))";
  return cases.map((c) => {
    const dir = mkdtempSync(join(tmpdir(), "slack-dotenv-"));
    const empty = mkdtempSync(join(tmpdir(), "slack-dotenv-empty-"));
    try {
      for (const [name, text] of Object.entries(c.files)) {
        if (name.endsWith("/")) mkdirSync(join(dir, name), { recursive: true });
        else writeFileSync(join(dir, name), text);
      }
      const env = { PATH: process.env.PATH ?? "", HOME: process.env.HOME ?? "", ...c.env };
      const read = (cwd: string): Record<string, string> => {
        const r = spawnSync("bun", ["-e", probe], { cwd, env, encoding: "utf8" });
        if (r.status !== 0) throw new Error(`bun failed in ${cwd}: ${r.stderr}`);
        return JSON.parse(r.stdout) as Record<string, string>;
      };
      const before = read(empty);
      const after = read(dir);
      const added = Object.fromEntries(Object.entries(after).filter(([k]) => !(k in before)));
      return { ...c, added };
    } finally {
      rmSync(dir, { recursive: true, force: true });
      rmSync(empty, { recursive: true, force: true });
    }
  });
}
