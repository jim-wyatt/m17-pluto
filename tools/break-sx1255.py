#!/usr/bin/env python3
"""Breaks the SX1255 code in copies of a worktree, one place at a time, and says whether
the tests notice. It takes some minutes and four times four cores.

usage: break-sx1255.py WORKTREE [NUMBER...]     only these, counted from 0
"""
import subprocess,shutil,sys,os,concurrent.futures as cf
W=os.path.realpath(sys.argv[1]); B=os.path.expanduser(os.environ.get('M17_SCRATCH','~/.cache/m17-scratch'))+'/mut'
R='crates/m17-radio/src/hat.rs'; S='crates/hotspot/src/source/board.rs'; C='crates/hotspot/src/config.rs'; X='crates/m17-radio/src/sx1255.rs'; W_='crates/m17-radio/src/watchdog.rs'; K='crates/hotspot/src/board_sink.rs'; T='crates/hotspot/src/transmitter.rs'
M=[(R,'self.lost.swap(false, Relaxed)','self.lost.load(Relaxed)'),
(R,'impl Drop for Samples {\n    fn drop(&mut self) {\n        end(&mut self.program);','impl Drop for Samples {\n    fn drop(&mut self) {'),
(R,'const PATIENCE: Duration = Duration::from_secs(3)','const PATIENCE: Duration = Duration::from_secs(30)'),
(R,'                last = line;','                if last.is_empty() { last = line; }'),
(R,'if line.starts_with(word) {','if line.starts_with("x") {'),
(R,'SAMPLE_RATE as usize / 25','SAMPLE_RATE as usize / 50'),
(S,'Mixer::new(shift_hz','Mixer::new(-shift_hz'),
(S,'ppm: radio.ppm','ppm: 0.0'),
(S,'            chip.check()?;\n',''),
(S,'second && samples.overflowed()','false'),
(S,'let gain = radio.sx1255_gain();','let gain = m17_radio::sx1255::Gain::default();'),
(S,'    samples.read(&mut raw)?;\n    *shared','    *shared'),
(S,'        raw.clear();\n',''),
(C,'0.0..=sx1255::MAX_GAIN_DB','-10.0..=73.0'),
(C,'(sx1255::CHANNELS_MHZ, " with an SX1255")','(70.0..=6000.0, " with an SX1255")'),
(X,'find(|&l| f64::from(l) <= db)','find(|&l| f64::from(l) < db)'),
(X,'400.02..=510.0','400.0..=510.0'),
# transmitting
(X,'if !CHANNELS_HZ.contains(&self.channel_hz) {','if false {'),
(X,'if !(TX_MIN_GAIN_DB..=TX_MAX_GAIN_DB).contains(&self.gain_db) {','if false {'),
(X,'f64::from(self.channel_hz) * (1.0 + self.ppm * 1e-6)','f64::from(self.channel_hz) * (1.0 - self.ppm * 1e-6)'),
(X,'if loss >= -db && loss < least','if loss <= -db && loss < least'),
(X,'            self.held = true;\n            let _ = self.bus.reset(true);','            self.held = true;'),
(X,'            self.held = true;\n',''),
(X,'let gain = self.put(TX_GAIN, 0);','let gain = Ok(());'),
(X,'        if on.is_err() {\n            let _ = self.silence();\n        }\n',''),
(X,'if self.mode() != RECEIVE {','if false {'),
(X,'        self.wait_for(TX_LOCKED, "transmitter")?;\n',''),
(X,'self.put(MODE, self.mode() | TX_FRONT)?;','self.put(MODE, self.mode() | TX_PARTS)?;'),
(X,'off && self.marked == Some(mark)','off'),
(X,'(off && self','(self'),
(X,'if self.bus.read(MODE)? & TX_PARTS != TX_PARTS {','if false {'),
(X,'if self.bus.read(STATUS)? & TX_LOCKED == 0 {','if false {'),
(X,'MODE => !TX_PARTS,\n','MODE => 0xFF,\n'),
(X,'        self.put(TX_TAPS, 5)','        self.put(TX_TAPS, 2)'),
(X,'if !asleep.is_ok_and(|mode| mode == 0) {','if false {'),
(X,'x.clamp(-1.0, 1.0) * TX_AMPLITUDE','x * TX_AMPLITUDE'),
(W_,'>= STALLED','>= LIMIT'),
(W_,'>= LIMIT {','>= STALLED * 900 {'),
(W_,'(on.moved, on.given) = (now, given);','on.given = given;'),
(W_,'bus.read(MODE).is_ok_and(','bus.read(MODE).map_or(true, '),
(W_,'mode & 0x0F & !TX_PARTS','1'),
(W_,'bus.write(MARK, &[mark.wrapping_add(1)])?;','bus.write(MARK, &[mark])?;'),
(W_,'if bus.read(MODE)? != off {','if false {'),
(W_,'mode & TX_DRIVER == 0 && gain == 0','false'),
(W_,'    bus.reset(false)\n','    Ok(())\n'),
(W_,'"appl_ptr"','"hw_ptr"'),
(R,'const PLAY_PATIENCE: Duration = Duration::from_secs(1)','const PLAY_PATIENCE: Duration = Duration::from_secs(15)'),
(R,'        if !status.success() {\n            return Err(self.ended());\n        }\n',''),
(R,'if self.late.load(Relaxed) {','if false {'),
(R,'const LEAD: usize = 16_384','const LEAD: usize = 8_192'),
(K,'        self.proof = self.check_watchdog().map_err(|e| e.to_string());\n        if let Err(why)','        if let Err(why)'),
(K,'if let Some(why) = self.refusal() {','if let Some(why) = None::<String> {'),
(K,'self.shared.chip().as_mut().ok_or_else(away)?.on_air()','Ok(())'),
(K,'        self.write(&[Complex32::default(); TAIL])?;\n',''),
(K,'    let silenced = on_chip(&mut |chip| chip.silence().map(|()| None));','    let silenced = Ok(None::<WatchdogProof>);'),
(K,'ppm: config.radio.ppm','ppm: 0.0'),
(K,'gain_db: config.transmit.gain_db','gain_db: -39.0'),
(S,'    let _lent = Lent(shared);\n',''),
(C,'            sx1255::TX_MIN_GAIN_DB\n','            -89.75\n')]
bad=[(i,a) for i,(f,a,b) in enumerate(M) if open(f'{W}/{f}').read().count(a)!=1]
if bad: sys.exit(f'not there once: {bad}')
N=[int(n) for n in sys.argv[2:]] or list(range(len(M)))
def lane(k):
    d=f'{B}/{k}'; shutil.rmtree(d,ignore_errors=True)
    subprocess.run(['rsync','-a','--exclude','.git','--exclude','firmware','--exclude','target',W+'/',d+'/'],check=True)
    # Newer than what an earlier run has built, perhaps from a broken one.
    for f in {f for f,_,_ in M}: os.utime(f'{d}/{f}')
    e=dict(os.environ,CARGO_TARGET_DIR=f'{B}/t{k}',CARGO_BUILD_JOBS='4'); out=[]
    def test(): return subprocess.run('timeout -k 1 60 cargo test --locked -p m17-radio --lib --test hat --test sx1255 && timeout -k 1 100 cargo test --locked -p hotspot --lib --test parts --test program -- sx1255 board_sink',shell=True,cwd=d,env=e,capture_output=True,text=True)
    if k==0:
        r=test(); (lambda t: (out.append(t),print(t,flush=True)))(('unbroken',r.returncode==0,r.returncode,'' if r.returncode==0 else (r.stdout+r.stderr)[-1500:]))
    for i in N[k::4]:
        f,a,b=M[i]
        p=f'{d}/{f}'; s=open(p).read(); assert s.count(a)==1,(f,a,s.count(a))
        open(p,'w').write(s.replace(a,b)); r=test(); open(p,'w').write(s)
        built='error: could not compile' not in r.stderr
        (lambda t: (out.append(t),print(t,flush=True)))((i,'caught' if r.returncode and built else 'BUILD' if not built else 'MISSED',a[:60],r.returncode))
    return out
with cf.ThreadPoolExecutor(4) as x:
    for o in x.map(lane,range(4)):
        pass
