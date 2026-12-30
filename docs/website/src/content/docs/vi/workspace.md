---
title: "Điều hướng không gian làm việc"
description: "Sắp xếp tối đa 25 cửa sổ máy tính theo chỗ trống, điều hướng tab và các chế độ xem dự án, tổ chức cuộc trò chuyện và dùng không gian làm việc trên điện thoại."
---

Không gian làm việc đưa cuộc trò chuyện, tệp, Git và terminal vào cùng một trình duyệt. Các cửa sổ trên máy tính tổ chức chế độ xem; chúng không khởi chạy bộ điều khiển riêng hay cô lập thay đổi kho mã nguồn.

## Cửa sổ và tab {#windows-and-tabs}

Dùng menu thêm của một cửa sổ để mở cuộc trò chuyện, Tệp, Git, [pull request](/vi/pull-requests/), lịch sử, so sánh, Bản đồ trò chuyện, Canvas, Bảng trò chuyện, Ticket, một [tab trình duyệt](/vi/browser/) hoặc terminal. Mở [Quy trình](/vi/workflows/) từ menu **Thao tác khác** của thanh bên. Chia cạnh một chế độ xem hiện có và đổi kích thước từng phần cho phù hợp với tác vụ. Chuyển tab giữa các cửa sổ khi công việc thay đổi.

Không gian làm việc trên máy tính hỗ trợ tối đa 25 cửa sổ. Mỗi lần chia phải để lại cả hai cửa sổ mới rộng tối thiểu 360 pixel và cao tối thiểu 240 pixel. Nếu không chia được cửa sổ, hãy thoát chế độ toàn màn hình và cấp thêm chỗ cho cửa sổ.

Mỗi cửa sổ có tab đang hoạt động riêng. Một cửa sổ toàn màn hình tạm thời dành tiêu điểm cho một chế độ xem mà không bỏ phần còn lại của bố cục. Đóng một chế độ xem không phải thao tác giống như xóa cuộc trò chuyện hay dừng tác nhân. Hãy kiểm tra công việc đang chạy trong thanh bên trước khi bỏ mặc nó.

Để xem xét mã, hãy mở Bàn làm việc Git cạnh cuộc trò chuyện. Dùng Bản đồ trò chuyện để lần theo các fork và bàn giao, hoặc theo dõi công việc được ủy quyền trong thanh bên. Tránh mở nhiều cửa sổ hơn mức màn hình bạn hiển thị thoải mái.

[![Cuộc trò chuyện kiểm thử bộ nhớ đệm theo phiên bản với kết quả TypeScript và bài kiểm thử hồi quy cạnh Bàn làm việc Git hiển thị tệp đã stage, chưa stage và chưa theo dõi](../../../../../../screenshots/readme-development-loop-dark.png)](/screenshots/readme-development-loop-dark.png)

## Tổ chức thanh bên {#sidebar-organization}

Đổi tên cuộc trò chuyện để mô tả kết quả của chúng. Gắn thẻ cho công việc liên quan, ghim những cuộc trò chuyện bạn thường quay lại và lưu trữ công việc đã hoàn tất thay vì xóa ngữ cảnh hữu ích. Bộ lọc và tìm kiếm đã lưu giúp quản lý bộ sưu tập lớn; sắp xếp thủ công cho phép bạn đặt cuộc trò chuyện ở đầu hoặc cuối mục của nó.

Thanh bên tải cuộc trò chuyện và [lần chạy quy trình](/vi/workflows/#runs-in-the-sidebar) thành một danh sách. Một lần chạy dùng cùng kiểu dòng, nhóm, thứ tự, ghim và lưu trữ như cuộc trò chuyện, và các cuộc trò chuyện nó tạo ra nằm bên dưới nó. [Tìm kiếm](/vi/search/) mở thẳng một cuộc trò chuyện hoặc lần chạy, còn `workflow:` thu hẹp danh sách chỉ còn các lần chạy.

Hoàn tác lưu trữ khôi phục các cuộc trò chuyện đã xác nhận lưu trữ, kể cả phần tập hợp con đã xác nhận trong một lô thành công một phần. Hoàn tác thay đổi trạng thái lưu trữ, không thay đổi phần đang chọn của bạn. Xóa là một thao tác phá hủy riêng biệt.

## Ngữ cảnh dự án và máy tính {#project-and-machine-context}

Hãy kiểm tra trình thực thi và thư mục trước khi mở terminal, sửa tệp hay stage thay đổi Git. Cuộc trò chuyện mới giới hạn việc duyệt thư mục, ghim, worktree và mô hình theo máy tính đã chọn. Các chế độ xem có thể vẫn trỏ tới những kho khác nhau; việc chọn một cuộc trò chuyện không phải căn cứ để cho rằng mọi ô đang mở đã đổi đích.

## Trên thiết bị di động {#mobile}

Trên màn hình hẹp, hãy dùng điều hướng Trò chuyện, Git và Tệp. **Mở terminal** trong menu cuộc trò chuyện sẽ quay về một terminal đang chạy trên máy tính của cuộc trò chuyện hoặc bắt đầu một terminal ở đó. **Terminal** vẫn ở lại thanh cho đến khi bạn kết thúc mọi terminal; để luôn giữ nó ở đó, hãy bật nó trong **Cài đặt > Ứng dụng > Giao diện > Thanh điều hướng trên thiết bị di động**. Các chế độ xem khác truy cập qua menu của chúng thay vì ép dải tab máy tính lên màn hình điện thoại. **Mở PR** trong menu cuộc trò chuyện hiện các [pull request](/vi/pull-requests/) của dự án đã chọn. Thao tác quay lại giữ lại ngữ cảnh đã gọi nó khi có thể.

Dùng chế độ xem Danh sách của Canvas để đọc có cấu trúc trên màn hình nhỏ. Tùy chọn bố cục và hình thức thuộc về trình duyệt của bạn; điện thoại không cần bắt chước bố cục máy tính của bạn.

[![Cuộc trò chuyện xem lại bản phát hành trên thiết bị di động](../../../../../../screenshots/readme-mobile-coordination-dark.png)](/screenshots/readme-mobile-coordination-dark.png)

## Bàn phím và giao diện {#keyboard-and-appearance}

Mở **Cài đặt > Ứng dụng > Phím tắt** để xem, đổi hoặc tắt tổ hợp phím. Bảng lệnh mặc định dùng Cmd/Ctrl+P. Dùng **Giao diện** cho chủ đề và điều hướng di động, và **Hành vi** cho vị trí mở tệp cùng tiền tố gọi đoạn mẫu.

Để thực hiện các tác vụ chi tiết, hãy tiếp tục đến [điều khiển cuộc trò chuyện](/vi/chats/), [xem xét Git](/vi/git/) hoặc [ticket](/vi/tickets/).

## Các tác vụ khác trong không gian làm việc {#more-workspace-tasks}

<div>
<p id="model"><a href="/vi/concepts/">Khái niệm cốt lõi</a>: thực thi, dự án và cách tổ chức.</p>
<p id="first-chat"><a href="/vi/getting-started/#start-your-first-chat">Bắt đầu cuộc trò chuyện đầu tiên</a> với dự án và mô hình được chỉ định rõ.</p>
<p id="control"><a href="/vi/queues-and-steering/">Điều khiển lượt đang chạy</a>: hàng đợi, định hướng, tạm dừng và dừng.</p>
<p id="organize"><a href="/vi/boards/">Bảng trò chuyện</a>, <a href="/vi/canvases/">Canvas</a> và <a href="/vi/chat-map/">Bản đồ trò chuyện</a> tổ chức các khía cạnh khác nhau của công việc.</p>
<p id="context"><a href="/vi/preambles/">Chỉ dẫn mở đầu</a>, <a href="/vi/snippets/">đoạn mẫu</a> và <a href="/vi/executors/handoffs/">fork và bàn giao</a> quản lý ngữ cảnh.</p>
<p id="search"><a href="/vi/search/">Tìm cuộc trò chuyện</a> bằng bộ lọc và tìm kiếm trong bản ghi hội thoại.</p>
<p id="review"><a href="/vi/git/">Xem lại thay đổi Git</a> và <a href="/vi/pull-requests/">duyệt pull request</a>.</p>
<p id="shortcuts"><a href="/vi/keyboard-shortcuts/">Phím tắt</a> có thể cấu hình riêng cho từng trình duyệt.</p>
<p id="persistence"><a href="/vi/backups/">Lưu trữ và sao lưu</a> phân biệt trạng thái của bộ điều khiển, trình thực thi và trình duyệt.</p>
</div>
