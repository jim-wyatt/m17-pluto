#!/usr/bin/env python3
"""Breaks the SX1255 code in copies of a worktree, one place at a time, and says whether
the tests notice. It takes two minutes and four times four cores.

usage: break-sx1255.py WORKTREE
"""
import subprocess,shutil,sys,os,concurrent.futures as cf
W=os.path.realpath(sys.argv[1]); B=os.path.expanduser(os.environ.get('M17_SCRATCH','~/.cache/m17-scratch'))+'/mut'
R='crates/m17-radio/src/hat.rs'; S='crates/hotspot/src/source/board.rs'; C='crates/hotspot/src/config.rs'; X='crates/m17-radio/src/sx1255.rs'
M=[(R,'self.lost.swap(false, Relaxed)','self.lost.load(Relaxed)'),
(R,'    fn drop(&mut self) {\n        self.end();','    fn drop(&mut self) {'),
(R,'const PATIENCE: Duration = Duration::from_secs(3)','const PATIENCE: Duration = Duration::from_secs(30)'),
(R,'                        last = line;','                        if last.is_empty() { last = line; }'),
(R,'if line.starts_with("overrun") {','if line.starts_with("underrun") {'),
(R,'SAMPLE_RATE as usize / 25','SAMPLE_RATE as usize / 50'),
(S,'Mixer::new(shift_hz','Mixer::new(-shift_hz'),
(S,'ppm: radio.ppm','ppm: 0.0'),
(S,'            chip.check()?;\n',''),
(S,'second && samples.overflowed()','false'),
(S,'let gain = radio.sx1255_gain();','let gain = m17_radio::sx1255::Gain::default();'),
(S,'    samples.read(&mut raw)?;\n    deliver','    deliver'),
(S,'        raw.clear();\n',''),
(C,'0.0..=sx1255::MAX_GAIN_DB','-10.0..=73.0'),
(C,'(sx1255::CHANNELS_MHZ, " with an SX1255")','(70.0..=6000.0, " with an SX1255")'),
('crates/hotspot/src/transmitter.rs','if config.radio.is_sx1255() {','if false {'),
('crates/hotspot/src/summary.rs',' && !radio.is_sx1255()',''),
(X,'find(|&l| f64::from(l) <= db)','find(|&l| f64::from(l) < db)'),
(X,'400.02..=510.0','400.0..=510.0')]
def lane(k):
    d=f'{B}/{k}'; shutil.rmtree(d,ignore_errors=True)
    subprocess.run(['rsync','-a','--exclude','.git','--exclude','firmware','--exclude','target',W+'/',d+'/'],check=True)
    e=dict(os.environ,CARGO_TARGET_DIR=f'{B}/t{k}',CARGO_BUILD_JOBS='4'); out=[]
    def test(): return subprocess.run('timeout -k 1 100 cargo test --locked -p m17-radio -p hotspot --lib --test parts --test program sx1255 && timeout -k 1 60 cargo test --locked -p m17-radio --lib --test hat',shell=True,cwd=d,env=e,capture_output=True,text=True)
    if k==0:
        r=test(); (lambda t: (out.append(t),print(t,flush=True)))(('unbroken',r.returncode==0))
    for i,(f,a,b) in enumerate(M):
        if i%4!=k: continue
        p=f'{d}/{f}'; s=open(p).read(); assert s.count(a)==1,(f,a,s.count(a))
        open(p,'w').write(s.replace(a,b)); r=test(); open(p,'w').write(s)
        built='error: could not compile' not in r.stderr
        (lambda t: (out.append(t),print(t,flush=True)))((i,'caught' if r.returncode and built else 'BUILD' if not built else 'MISSED',a[:60],r.returncode))
    return out
with cf.ThreadPoolExecutor(4) as x:
    for o in x.map(lane,range(4)):
        pass
