// Explicit opt-in firmware oracle. Never opens devices or fetches dependencies.
// Prepared assets/adaptations are documented in MACHINE-CONNECTOR-QUALIFICATION.
const fs = require('node:fs');
const path = require('node:path');
const crypto = require('node:crypto');
const root = path.resolve(process.argv[2]);
const transcript = fs.openSync(process.argv[3], 'w');
function checked(file, hash) {
  const bytes = fs.readFileSync(path.join(root, file));
  if (crypto.createHash('sha256').update(bytes).digest('hex') !== hash) {
    throw Error(`Unexpected oracle asset: ${file}`);
  }
  return bytes;
}
checked('avr8js-0.21.1.tgz', 'febfe96e73a840cdb6cc6e583433af2badb8c85421f38545cf5d802802ed35e8');
checked('package/dist/cjs/peripherals/timer.js', '878d1dd0005add6ce55a93493d77655129c94a47350e474be4c3498704d2443f');
checked('package/dist/cjs/peripherals/usart.js', '0755af1e04b01a0a411b098a9924ae032f3fcdc2b486d9a85a51b8f7a4f708f7');
const raw = process.argv.includes('--grbl-1.1f')
  ? checked('grbl_v1.1f.20170801.hex', '79152dc5c7e2539d8b3cf691159e6d61d0322afca6efa6fefd04a6532b117d6c')
  : checked('grbl_v1.1h.20190825.hex', '1198b33233d0d89e5798916b1d3125d16dd520bf10cfaa44caaee6074673165d');
const avr = require(path.join(root, 'package/dist/cjs/index.js'));
const flash = new Uint8Array(32768).fill(255);
let base = 0, eof = false;
for (const line of raw.toString().trim().split(/\r?\n/)) {
  if (!/^:[0-9a-f]+$/i.test(line)) throw Error('Invalid HEX record');
  const bytes = Buffer.from(line.slice(1), 'hex');
  if (bytes.length !== bytes[0] + 5 || bytes.reduce((a, b) => a + b, 0) % 256) throw Error('Invalid HEX checksum');
  const addr = bytes.readUInt16BE(1), type = bytes[3], data = bytes.subarray(4, -1);
  if (type === 0) {
    if (base + addr + data.length > flash.length) throw Error('Flash overflow');
    flash.set(data, base + addr);
  } else if (type === 1) eof = true;
  else if (type === 4) base = data.readUInt16BE() * 65536;
  else throw Error(`Unsupported HEX record ${type}`);
}
if (!eof) throw Error('Missing HEX EOF');
const eeprom = new avr.EEPROMMemoryBackend(1024);
const finalStartLimit = process.argv.includes('--final-start-limit');
let cpu, uart, limitPort, pending = [], lines = [], partial = '', exposed = false;
let hostLine = '', offsetQueries = 0, statusQueriesAfterRecheck = 0;
function record(kind, value) {
  fs.writeSync(transcript, JSON.stringify({ cycles: cpu.cycles, kind, value }) + '\n');
}
function boot() {
  cpu = new avr.CPU(new Uint16Array(flash.buffer), 2048);
  for (const config of [avr.timer0Config, avr.timer1Config, avr.timer2Config]) new avr.AVRTimer(cpu, config);
  for (const config of [avr.portBConfig, avr.portCConfig, avr.portDConfig]) {
    const port = new avr.AVRIOPort(cpu, config);
    if (config === avr.portBConfig) limitPort = port;
    for (let pin = 0; pin < 8; pin++) port.setPin(pin, true);
  }
  new avr.AVREEPROM(cpu, eeprom);
  uart = new avr.AVRUSART(cpu, avr.usart0Config, 16000000);
  if (process.argv.includes('--uart-debug')) {
    const setFlag = cpu.setInterruptFlag.bind(cpu), clearFlag = cpu.clearInterrupt.bind(cpu);
    cpu.setInterruptFlag = interrupt => {
      if (exposed && interrupt.flagRegister === 0xc0) record('UART_FLAG_SET', { pc: cpu.pc, mask: interrupt.flagMask, flags: cpu.data[0xc0] });
      return setFlag(interrupt);
    };
    cpu.clearInterrupt = (interrupt, ...args) => {
      if (exposed && interrupt.flagRegister === 0xc0) record('UART_FLAG_CLEAR', { pc: cpu.pc, mask: interrupt.flagMask, flags: cpu.data[0xc0] });
      return clearFlag(interrupt, ...args);
    };
    for (const register of [0xc0, 0xc1, 0xc6]) {
      const write = cpu.writeHooks[register];
      cpu.writeHooks[register] = (...args) => {
        if (exposed) record('UART_REGISTER_WRITE', { pc: cpu.pc, register, value: args[0], flags: cpu.data[0xc0] });
        return write(...args);
      };
    }
  }
  const readUart = cpu.readHooks[avr.usart0Config.UDR];
  cpu.readHooks[avr.usart0Config.UDR] = address => {
    const byte = readUart(address);
    if (exposed) record('UART_CONSUMED', byte);
    return byte;
  };
  pending = []; lines = []; partial = '';
  uart.onByteTransmit = byte => {
    if (exposed) process.stdout.write(Buffer.from([byte]));
    partial += String.fromCharCode(byte);
    if (byte === 10) {
      const line = partial.trim(); partial = ''; lines.push(line);
      if (lines.length > 512) lines.shift();
      record('RX', line);
    }
  };
}
function step(cycles) {
  const end = cpu.cycles + cycles;
  while (cpu.cycles < end) {
    if (pending.length && !uart.rxBusy && uart.rxEnable && uart.writeByte(pending[0])) {
      if (exposed) record('UART_FRAME', pending[0]);
      pending.shift();
    }
    const opcode = cpu.progMem[cpu.pc], wasEnabled = cpu.interruptsEnabled;
    avr.avrInstruction(cpu);
    // A rising I-bit (including SREG restoration) permits one next instruction.
    // Keep peripheral clock events live while deferring only this dispatch tick.
    const defer = opcode === 0x9518 || opcode === 0x9478 || (!wasEnabled && cpu.interruptsEnabled);
    if (defer) cpu.data[95] &= 127;
    cpu.tick();
    if (defer) cpu.data[95] |= 128;
  }
}
function until(predicate, maxCycles) {
  const end = cpu.cycles + maxCycles;
  while (!predicate()) {
    if (cpu.cycles >= end) throw Error('Oracle bootstrap cycle deadline');
    step(16000);
  }
}
// Configure private emulated EEPROM, then boot again. All host-visible replies
// after FIXTURE_READY originate in a fresh instance of the official firmware.
boot();
until(() => lines.some(line => line.startsWith('Grbl ')), 160000000);
lines = []; pending.push(...Buffer.from('$32=1\n'));
until(() => lines.includes('ok'), 16000000);
if (finalStartLimit) {
  lines = []; pending.push(...Buffer.from('$21=1\n'));
  until(() => lines.includes('ok'), 16000000);
}
if (process.argv.includes('--buffers')) {
  lines = []; pending.push(...Buffer.from('$10=3\n'));
  until(() => lines.includes('ok'), 16000000);
}
boot();
process.stdout.write('FIXTURE_READY\n');
exposed = true;
function triggerFinalStartLimit(data) {
  for (const byte of data) {
    if (byte === 63) { // Real-time status requests are not part of a line.
      if (offsetQueries === 2 && ++statusQueriesAfterRecheck === 2) {
        // The first query finishes the recheck. The next reads the position
        // immediately before Start. Drive PB1 before its UART reply.
        record('LIMIT_INPUT', { pin: 'PB1', value: 0 });
        limitPort.setPin(1, false);
        return;
      }
    } else if (byte === 10) {
      if (hostLine === '$#') offsetQueries++;
      hostLine = '';
    } else {
      hostLine += String.fromCharCode(byte);
    }
  }
}
process.stdin.on('data', data => {
  if (pending.length + data.length > 4096) throw Error('Oracle input queue overflow');
  record('TX', [...data]);
  if (finalStartLimit && statusQueriesAfterRecheck < 2) triggerFinalStartLimit(data);
  pending.push(...data);
});
process.stdin.on('end', () => process.exit(0));
const start = performance.now();
let nextDiagnostic = 0;
function run() {
  if (performance.now() - start > 60000) throw Error('Oracle wall-time watchdog');
  // Catch up in bounded batches, yielding for host I/O and cancellation.
  const target = Math.floor((performance.now() - start) * 16000);
  if (cpu.cycles < target) step(Math.min(target - cpu.cycles, 160000));
  if (process.argv.includes('--buffers') && cpu.cycles >= nextDiagnostic) {
    const events = [];
    for (let event = cpu.nextClockEvent; event && events.length < 20; event = event.next) {
      events.push({ due: event.cycles, callback: String(event.callback).slice(0, 80) });
    }
    record('CPU', { pc: cpu.pc, sp: cpu.SP, sreg: cpu.SREG, nextInterrupt: cpu.nextInterrupt,
      ucsra: cpu.data[0xc0], ucsrb: cpu.data[0xc1], timsk1: cpu.data[0x6f],
      tccrb1: cpu.data[0x81], ocr1a: cpu.data16[0x88 / 2], pending: pending.length,
      partialLength: partial.length, partialTail: partial.slice(-40), events });
    nextDiagnostic = cpu.cycles + 8000000;
  }
  setTimeout(run, 1);
}
run();
